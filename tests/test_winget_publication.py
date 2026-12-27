"""Behavioral regression checks and negative controls for WinGet publication (#1030)."""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

import pytest
import yaml

ROOT: Final[Path] = Path(__file__).resolve().parent.parent
RELEASE_WORKFLOW: Final[Path] = ROOT / ".github" / "workflows" / "release.yml"
SCHEMA_DIR: Final[Path] = ROOT / "tests" / "fixtures" / "winget"
VERSION: Final[str] = "0.9.12"
TAG: Final[str] = f"v{VERSION}"
PACKAGE: Final[str] = "Dreamference.Ragon"

FAKE_GH: Final[str] = """#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
if args[0] == "release":
    Path("SHA256SUMS").write_text(Path("fixture-sums").read_text(encoding="utf-8"), encoding="utf-8")
    sys.exit(0)

method, path = (args[2], args[3]) if args[1] == "--method" else ("GET", args[1])
data = json.load(sys.stdin) if "--input" in args else None
with Path("calls.jsonl").open("a", encoding="utf-8") as log:
    log.write(json.dumps([method, path, data]) + "\\n")

mode = os.environ.get("WINGET_CASE", "existing")
version = os.environ["VERSION"]
old_root = "manifests/d/Dreamference/Ragon/0.9.8.1/"
pr_initial = {
    "state": "open",
    "number": 489142,
    "head": {"repo": {"full_name": "fixture/winget-pkgs"}, "ref": "request", "sha": "first-parent"},
    "title": "old",
    "html_url": "https://example.invalid/pr/489142",
}
pr_version = {
    "state": "open",
    "number": 512345,
    "head": {
        "repo": {"full_name": "fixture/winget-pkgs"},
        "ref": f"Dreamference.Ragon-{version}",
        "sha": "version-parent",
    },
    "title": f"New version: Dreamference.Ragon version {version}",
    "html_url": "https://example.invalid/pr/512345",
}

if "/releases/" in path:
    obj = json.loads(Path("fixture-release.json").read_text(encoding="utf-8"))
elif path.endswith("/pulls/489142") and method == "GET":
    obj = pr_initial if mode == "existing" else {"state": "closed", "merged": True}
elif path.endswith("/pulls/489142/files?per_page=100"):
    obj = [
        {"filename": f"{old_root}Dreamference.Ragon{suffix}.yaml", "status": "added"}
        for suffix in ("", ".installer", ".locale.en-US")
    ]
elif "/pulls?state=" in path:
    if mode == "closed":
        obj = [{**pr_version, "state": "closed"}]
    elif mode == "existing_retry":
        obj = [pr_version]
    else:
        obj = []
elif "matching-refs" in path:
    obj = (
        [{"ref": f"refs/heads/Dreamference.Ragon-{version}", "object": {"sha": "retry-parent"}}]
        if mode in {"branch_retry", "existing_retry"}
        else []
    )
elif path.endswith("/git/ref/heads/master"):
    obj = {"object": {"sha": "upstream-parent"}}
elif "/git/commits/" in path:
    obj = {"tree": {"sha": "base-tree"}}
elif path.endswith("/git/trees"):
    unchanged = mode in {"branch_retry", "existing_retry"}
    obj = {"sha": "base-tree" if unchanged else "updated-tree"}
elif path.endswith("/git/commits") and method == "POST":
    obj = {"sha": "new-commit"}
elif "/git/refs" in path:
    obj = {}
elif "/pulls" in path and method in {"PATCH", "POST"}:
    obj = pr_initial if mode == "existing" else pr_version
else:
    raise SystemExit(f"unexpected gh api call: {method} {path}")

print(json.dumps(obj))
"""

FAKE_JQ: Final[str] = """#!/usr/bin/env python3
import json
import sys
from pathlib import Path

args = sys.argv[1:]
assert args[0] == "-e" and args[1] == "--arg", args
var_name, var_val, expr, file_path = args[2], args[3], args[4], args[5]
doc = json.loads(Path(file_path).read_text(encoding="utf-8"))
if var_name == "tag":
    ok = doc.get("tag_name") == var_val and not (doc.get("draft") or doc.get("prerelease"))
elif var_name == "name":
    ok = any(asset.get("name") == var_val for asset in doc.get("assets", []))
else:
    raise SystemExit(f"unsupported jq filter: {args!r}")
sys.exit(0 if ok else 1)
"""


def _winget_steps() -> tuple[str, str, str]:
    workflow = yaml.safe_load(RELEASE_WORKFLOW.read_text(encoding="utf-8"))
    steps = workflow["jobs"]["winget"]["steps"]
    return steps[0]["run"], steps[1]["run"], steps[2]["run"]


def _resolve_ref(ref: str, root: dict[str, Any]) -> dict[str, Any]:
    assert ref.startswith("#/definitions/"), f"unsupported schema ref: {ref}"
    key = ref.removeprefix("#/definitions/")
    target = root["definitions"][key]
    assert isinstance(target, dict)
    return target


def _check_type(value: Any, kind: str) -> bool:
    if kind == "null":
        return value is None
    if kind == "boolean":
        return isinstance(value, bool)
    if kind == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if kind == "number":
        return isinstance(value, int | float) and not isinstance(value, bool)
    types: dict[str, type[Any]] = {"string": str, "array": list, "object": dict}
    return isinstance(value, types[kind])


def _validate_string(value: str, schema: dict[str, Any], path: str) -> None:
    if "minLength" in schema and len(value) < schema["minLength"]:
        raise AssertionError(f"{path}: string shorter than {schema['minLength']}")
    if "maxLength" in schema and len(value) > schema["maxLength"]:
        raise AssertionError(f"{path}: string longer than {schema['maxLength']}")
    if "pattern" in schema and re.search(schema["pattern"], value) is None:
        raise AssertionError(f"{path}: {value!r} does not match {schema['pattern']!r}")


def _validate_array(
    value: list[Any], schema: dict[str, Any], root: dict[str, Any], path: str
) -> None:
    if "minItems" in schema and len(value) < schema["minItems"]:
        raise AssertionError(f"{path}: fewer than {schema['minItems']} items")
    if "maxItems" in schema and len(value) > schema["maxItems"]:
        raise AssertionError(f"{path}: more than {schema['maxItems']} items")
    if schema.get("uniqueItems"):
        rendered = [json.dumps(item, sort_keys=True) for item in value]
        if len(rendered) != len(set(rendered)):
            raise AssertionError(f"{path}: duplicate items in uniqueItems array")
    if "items" in schema:
        for idx, item in enumerate(value):
            _validate_schema(item, schema["items"], root, f"{path}[{idx}]")


def _validate_object(
    value: dict[str, Any],
    schema: dict[str, Any],
    root: dict[str, Any],
    path: str,
) -> None:
    for req in schema.get("required", ()):
        if req not in value:
            raise AssertionError(f"{path}: missing required key {req!r}")
    props = schema.get("properties")
    if isinstance(props, dict):
        unknown = set(value) - set(props)
        if unknown:
            raise AssertionError(f"{path}: unexpected properties {sorted(unknown)}")
        for key, val in value.items():
            _validate_schema(val, props[key], root, f"{path}.{key}")


def _validate_combinators(
    value: Any,
    schema: dict[str, Any],
    root: dict[str, Any],
    path: str,
) -> None:
    if "not" in schema:
        try:
            _validate_schema(value, schema["not"], root, path)
        except AssertionError:
            pass
        else:
            raise AssertionError(f"{path}: matched forbidden 'not' schema")
    if "oneOf" in schema:
        matches = 0
        for option in schema["oneOf"]:
            try:
                _validate_schema(value, option, root, path)
                matches += 1
            except AssertionError:
                continue
        if matches != 1:
            raise AssertionError(f"{path}: matched {matches} branches of oneOf")


def _validate_declared_type(value: Any, schema: dict[str, Any], path: str) -> None:
    expected_type = schema.get("type")
    if isinstance(expected_type, str) and not _check_type(value, expected_type):
        raise AssertionError(f"{path}: expected {expected_type}, got {type(value).__name__}")
    if isinstance(expected_type, list) and not any(_check_type(value, t) for t in expected_type):
        raise AssertionError(f"{path}: expected one of {expected_type}, got {type(value).__name__}")


def _validate_number(value: int | float, schema: dict[str, Any], path: str) -> None:
    if "minimum" in schema and value < schema["minimum"]:
        raise AssertionError(f"{path}: {value} < {schema['minimum']}")
    if "maximum" in schema and value > schema["maximum"]:
        raise AssertionError(f"{path}: {value} > {schema['maximum']}")


def _validate_schema(
    value: Any, schema: dict[str, Any], root: dict[str, Any], path: str = "$"
) -> None:
    if "$ref" in schema:
        _validate_schema(value, _resolve_ref(schema["$ref"], root), root, path)
        return
    _validate_declared_type(value, schema, path)
    if "const" in schema and value != schema["const"]:
        raise AssertionError(f"{path}: expected const {schema['const']!r}, got {value!r}")
    if "enum" in schema and value not in schema["enum"]:
        raise AssertionError(f"{path}: {value!r} not in enum {schema['enum']!r}")
    if isinstance(value, int | float) and not isinstance(value, bool):
        _validate_number(value, schema, path)
    if isinstance(value, str):
        _validate_string(value, schema, path)
    if isinstance(value, list):
        _validate_array(value, schema, root, path)
    if isinstance(value, dict):
        _validate_object(value, schema, root, path)
    _validate_combinators(value, schema, root, path)


def _install_tools(case_dir: Path) -> Path:
    tools = case_dir / "tools"
    tools.mkdir(exist_ok=True)
    gh = tools / "gh"
    gh.write_text(
        FAKE_GH.replace("/usr/bin/env python3", sys.executable),
        encoding="utf-8",
    )
    gh.chmod(0o755)
    if shutil.which("jq") is None:
        jq = tools / "jq"
        jq.write_text(
            FAKE_JQ.replace("/usr/bin/env python3", sys.executable),
            encoding="utf-8",
        )
        jq.chmod(0o755)
    return tools


def _run_step(script: str, case_dir: Path, **overrides: str) -> subprocess.CompletedProcess[str]:
    case_dir.mkdir(parents=True, exist_ok=True)
    tools = _install_tools(case_dir)
    py_dir = str(Path(sys.executable).parent)
    env = {
        "PATH": os.pathsep.join((str(tools), py_dir, os.environ.get("PATH", os.defpath))),
        "GITHUB_OUTPUT": str(case_dir / "github_output.txt"),
        "VERSION": VERSION,
        "TAG": TAG,
        "GITHUB_REPOSITORY": "dreamference/ragon",
        "WINGET_REFRESH": "true",
        "WINGET_TOKEN": "fixture-token",
        "WINGET_FORK": "fixture/winget-pkgs",
        "WINGET_CASE": "existing",
    }
    return subprocess.run(
        ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
        cwd=case_dir,
        env=env | overrides,
        text=True,
        capture_output=True,
        check=False,
    )


def _write_release_fixtures(
    case_dir: Path,
    *,
    missing_arm64: bool = False,
    corrupt_checksum: bool = False,
    release_tag: str = TAG,
) -> list[dict[str, str]]:
    case_dir.mkdir(parents=True, exist_ok=True)
    assets: list[dict[str, str]] = []
    sums: list[str] = []
    for arch in ("x64", "arm64"):
        if missing_arm64 and arch == "arm64":
            continue
        name = f"Ragon-Setup-{VERSION}-{arch}.exe"
        digest = hashlib.sha256(f"disposable-{arch}-installer".encode()).hexdigest()
        assets.append({"name": name, "digest": f"sha256:{digest}"})
        recorded = "f" * 64 if corrupt_checksum else digest
        sums.append(f"{recorded}  {name}\n")
    (case_dir / "fixture-release.json").write_text(
        json.dumps(
            {
                "tag_name": release_tag,
                "draft": False,
                "prerelease": False,
                "assets": assets,
            }
        ),
        encoding="utf-8",
    )
    (case_dir / "fixture-sums").write_text("".join(sums), encoding="utf-8")
    return assets


def _recorded_calls(case_dir: Path) -> list[list[Any]]:
    log = case_dir / "calls.jsonl"
    if not log.is_file():
        return []
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]


def _assert_manifests_valid(case_dir: Path, assets: list[dict[str, str]]) -> None:
    manifests = sorted((case_dir / "winget-manifests").glob("*.yaml"))
    assert len(manifests) == 3, manifests
    expected_digests = {a["name"]: a["digest"].split(":", 1)[1].upper() for a in assets}
    seen_types: set[str] = set()
    for path in manifests:
        doc = yaml.safe_load(path.read_text(encoding="utf-8"))
        assert isinstance(doc, dict)
        kind = doc["ManifestType"]
        seen_types.add(kind)
        schema = json.loads((SCHEMA_DIR / f"{kind}.1.12.0.schema.json").read_text(encoding="utf-8"))
        _validate_schema(doc, schema, schema)
        assert doc["PackageIdentifier"] == PACKAGE
        assert doc["PackageVersion"] == VERSION
        if kind == "installer":
            assert len(doc["Installers"]) == 2
            for entry in doc["Installers"]:
                name = f"Ragon-Setup-{VERSION}-{entry['Architecture']}.exe"
                assert entry["InstallerSha256"] == expected_digests[name]
                assert (
                    entry["InstallerUrl"]
                    == f"https://github.com/dreamference/ragon/releases/download/{TAG}/{name}"
                )
    assert seen_types == {"version", "installer", "defaultLocale"}


def _check_config_gate(case_dir: Path, script: str) -> None:
    no_token = _run_step(script, case_dir / "no-token", WINGET_TOKEN="")
    assert no_token.returncode == 0
    assert "WINGET_TOKEN is not set" in no_token.stdout
    assert not (case_dir / "no-token" / "github_output.txt").exists()

    bad_fork = _run_step(script, case_dir / "bad-fork", WINGET_FORK="microsoft/winget-pkgs")
    assert bad_fork.returncode == 0
    assert "set WINGET_FORK to the submission fork" in bad_fork.stdout
    assert not (case_dir / "bad-fork" / "github_output.txt").exists()

    enabled = _run_step(script, case_dir / "enabled")
    assert enabled.returncode == 0
    assert (case_dir / "enabled" / "github_output.txt").read_text(
        encoding="utf-8"
    ) == "enabled=true\n"


def _check_manifest_generation(case_dir: Path, script: str) -> None:
    refresh_dir = case_dir / "refresh"
    assets = _write_release_fixtures(refresh_dir)
    refresh = _run_step(script, refresh_dir, WINGET_REFRESH="true")
    assert refresh.returncode == 0, refresh.stderr
    assert (refresh_dir / "github_output.txt").read_text(encoding="utf-8") == "ready=true\n"
    assert _recorded_calls(refresh_dir)[0][1].endswith("/releases/latest")
    _assert_manifests_valid(refresh_dir, assets)

    tagged_dir = case_dir / "tagged"
    assets = _write_release_fixtures(tagged_dir)
    tagged = _run_step(script, tagged_dir, WINGET_REFRESH="false")
    assert tagged.returncode == 0, tagged.stderr
    assert _recorded_calls(tagged_dir)[0][1].endswith(f"/releases/tags/{TAG}")
    _assert_manifests_valid(tagged_dir, assets)


def _check_checksum_rejection(case_dir: Path, script: str) -> None:
    _write_release_fixtures(case_dir, corrupt_checksum=True)
    result = _run_step(script, case_dir)
    assert result.returncode != 0
    assert "no unique checksum" in result.stderr
    assert not (case_dir / "github_output.txt").exists()


def _check_missing_installer_and_stale_tag(case_dir: Path, script: str) -> None:
    missing_dir = case_dir / "missing"
    _write_release_fixtures(missing_dir, missing_arm64=True)
    missing = _run_step(script, missing_dir)
    assert missing.returncode == 0
    assert "has no arm64 desktop installer" in missing.stdout
    assert not (missing_dir / "github_output.txt").exists()

    stale_dir = case_dir / "stale"
    _write_release_fixtures(stale_dir, release_tag="v0.9.11")
    stale = _run_step(script, stale_dir)
    assert stale.returncode != 0
    assert not (stale_dir / "github_output.txt").exists()


def _prepare_generated(case_dir: Path, generate_script: str) -> None:
    _write_release_fixtures(case_dir)
    gen = _run_step(generate_script, case_dir)
    assert gen.returncode == 0, gen.stderr
    (case_dir / "calls.jsonl").unlink(missing_ok=True)


def _check_submission_existing(case_dir: Path, generate_script: str, publish_script: str) -> None:
    _prepare_generated(case_dir, generate_script)
    done = _run_step(publish_script, case_dir, WINGET_CASE="existing")
    assert done.returncode == 0, done.stderr
    writes = [(m, p, d) for m, p, d in _recorded_calls(case_dir) if m != "GET"]
    entries = writes[0][2]["tree"]
    added = [e for e in entries if "content" in e]
    removed = [e for e in entries if "sha" in e and e["sha"] is None]
    assert len(added) == 3 and all(f"/{VERSION}/" in e["path"] for e in added)
    assert len(removed) == 3 and all("/0.9.8.1/" in e["path"] for e in removed)
    assert writes[2][0] == "PATCH" and writes[2][2]["force"] is False
    assert writes[-1][0] == "PATCH" and writes[-1][1].endswith("/pulls/489142")
    assert not any(m == "POST" and p.endswith("/pulls") for m, p, _ in writes)


def _check_submission_retries_and_closed(
    case_dir: Path,
    generate_script: str,
    publish_script: str,
) -> None:
    existing_retry = case_dir / "existing-retry"
    _prepare_generated(existing_retry, generate_script)
    done = _run_step(publish_script, existing_retry, WINGET_CASE="existing_retry")
    assert done.returncode == 0, done.stderr
    writes = [(m, p, d) for m, p, d in _recorded_calls(existing_retry) if m != "GET"]
    assert [p for _, p, _ in writes] == ["repos/fixture/winget-pkgs/git/trees"]

    branch_retry = case_dir / "branch-retry"
    _prepare_generated(branch_retry, generate_script)
    done = _run_step(publish_script, branch_retry, WINGET_CASE="branch_retry")
    assert done.returncode == 0, done.stderr
    writes = [(m, p, d) for m, p, d in _recorded_calls(branch_retry) if m != "GET"]
    assert [p for _, p, _ in writes] == [
        "repos/fixture/winget-pkgs/git/trees",
        "repos/microsoft/winget-pkgs/pulls",
    ]

    new_dir = case_dir / "new"
    _prepare_generated(new_dir, generate_script)
    done = _run_step(publish_script, new_dir, WINGET_CASE="new")
    assert done.returncode == 0, done.stderr
    writes = [(m, p, d) for m, p, d in _recorded_calls(new_dir) if m != "GET"]
    assert writes[2][2]["ref"] == f"refs/heads/{PACKAGE}-{VERSION}"
    assert writes[-1][0] == "POST" and writes[-1][1].endswith("/pulls")

    closed_dir = case_dir / "closed"
    _prepare_generated(closed_dir, generate_script)
    done = _run_step(publish_script, closed_dir, WINGET_CASE="closed")
    assert done.returncode == 0, done.stderr
    assert [c for c in _recorded_calls(closed_dir) if c[0] != "GET"] == []
    assert "already handled" in done.stdout


def test_winget_steps_use_nothing_that_needs_bash_4() -> None:
    """The steps must run on macOS, whose bash 3.2 has no `${VAR,,}` or `${VAR^^}`."""
    for index, step in enumerate(_winget_steps()):
        assert not re.search(r"\$\{[A-Za-z_]\w*(?:,,?|\^\^?)[^}]*\}", step), index


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu release.yml bash steps")
def test_winget_release_steps_exercise_config_manifests_and_idempotent_submission(
    tmp_path: Path,
) -> None:
    """Run all three real WinGet step bodies from release.yml offline against disposable fixtures."""
    config_step, generate_step, publish_step = _winget_steps()
    _check_config_gate(tmp_path / "gate", config_step)
    _check_manifest_generation(tmp_path / "manifests", generate_step)
    _check_checksum_rejection(tmp_path / "checksum", generate_step)
    _check_missing_installer_and_stale_tag(tmp_path / "edges", generate_step)
    _check_submission_existing(tmp_path / "existing", generate_step, publish_step)
    _check_submission_retries_and_closed(tmp_path / "modes", generate_step, publish_step)


@pytest.mark.skipif(sys.platform == "win32", reason="runs Ubuntu release.yml bash steps")
@pytest.mark.parametrize(
    ("name", "step_index", "old", "new", "checker"),
    [
        (
            "missing-token",
            0,
            '-z "$WINGET_TOKEN"',
            '-n "$WINGET_TOKEN"',
            lambda d, c, _g, _p: _check_config_gate(d, c),
        ),
        (
            "invalid-schema",
            1,
            "InstallerType: nullsoft",
            "InstallerType: fixture-invalid",
            lambda d, _c, g, _p: _check_manifest_generation(d, g),
        ),
        (
            "refresh-endpoint",
            1,
            "== true",
            "== false",
            lambda d, _c, g, _p: _check_manifest_generation(d, g),
        ),
        (
            "checksum-mismatch",
            1,
            "or digest !=",
            "or False and digest !=",
            lambda d, _c, g, _p: _check_checksum_rejection(d, g),
        ),
        (
            "missing-installer",
            1,
            "exit 0",
            "exit 1",
            lambda d, _c, g, _p: _check_missing_installer_and_stale_tag(d, g),
        ),
        (
            "stale-refresh-tag",
            1,
            ".tag_name == $tag",
            ".tag_name != $tag",
            lambda d, _c, g, _p: _check_missing_installer_and_stale_tag(d, g),
        ),
        (
            "forced-ref-update",
            2,
            '"force": False',
            '"force": True',
            lambda d, _c, g, p: _check_submission_existing(d, g, p),
        ),
        (
            "retry-duplicate-commit",
            2,
            "if updated != base_tree:",
            "if True:",
            lambda d, _c, g, p: _check_submission_retries_and_closed(d, g, p),
        ),
        (
            "retry-duplicate-pr",
            2,
            "request = next(iter(requests), None)",
            "request = None",
            lambda d, _c, g, p: _check_submission_retries_and_closed(d, g, p),
        ),
        (
            "existing-pr-duplicate",
            2,
            'if request:\n    if request["title"] != title:',
            'if False:\n    if request["title"] != title:',
            lambda d, _c, g, p: _check_submission_existing(d, g, p),
        ),
        (
            "closed-request-duplicate",
            2,
            'if request and request["state"] != "open":',
            "if False:",
            lambda d, _c, g, p: _check_submission_retries_and_closed(d, g, p),
        ),
    ],
)
def test_winget_negative_controls_fail_when_a_workflow_step_is_broken(
    tmp_path: Path,
    name: str,
    step_index: int,
    old: str,
    new: str,
    checker: Callable[[Path, str, str, str], None],
) -> None:
    """Breaking missing-token, schema, checksum, or retry logic turns its behavioral check red."""
    if name == "stale-refresh-tag" and shutil.which("jq") is None:
        # The broken step is a jq program; the stand-in for a machine without jq does not evaluate it.
        pytest.skip("needs jq: this case breaks the step's jq filter, and jq is not installed")
    steps = list(_winget_steps())
    assert old in steps[step_index], f"expected {old!r} in winget step {step_index} ({name})"
    steps[step_index] = steps[step_index].replace(old, new, 1)
    with pytest.raises(AssertionError):
        checker(tmp_path / name, steps[0], steps[1], steps[2])
