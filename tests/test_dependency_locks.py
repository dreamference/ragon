"""JavaScript lock integrity, lifecycle flags, and dependency count policy."""

import ast
import base64
import binascii
import json
import re
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
INSTALL = {"ci", "install", "i", "add"}
SHELL_INSTALL = re.compile(
    r"""(?:^[ \t]*|(?:&&|\|\||[;({]|^[ \t]*(?:-\s*)?run:)[ \t]*(?:(?:then|do)[ \t]+)?)"""
    r"""(?:[\w:]+=(?:"[^"]*"|'[^']*'|[^\s;]+)\s+|&\s+|(?:command|exec)\s+)*"""
    r"""["']?(?:[^\s"']*[/\\])?npm(?:\.cmd)?["']?\s+(?:ci|install|i|add)\b"""
    r"""((?: "[^"]*"| '[^']*'|[^;&|()\n#])*)""",
    re.IGNORECASE | re.MULTILINE,
)
JS_INSTALL = re.compile(
    r"""\b(?:spawn|spawnSync|execFile|execFileSync)\s*\(\s*"""
    r"""(?:["']npm(?:\.cmd)?["']|npm(?:Cmd|Path)?)\s*,\s*"""
    r"""\[\s*["'](?:ci|install|i|add)["']([^\]]*)\]""",
    re.MULTILINE,
)


def tracked():
    return subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True).split("\0")


def lock_paths():
    return sorted(
        path
        for path in tracked()
        if Path(path).name == "package-lock.json" and not path.startswith("codex/")
    )


def integrity_errors(lock, root):
    data = json.loads(lock.read_text(encoding="utf-8"))
    packages = data.get("packages", {})
    if data.get("lockfileVersion") != 3 or "" not in packages:
        yield f"{lock}: expected version 3 and a root package"
    for key, entry in packages.items():
        if not key:
            continue
        if entry.get("link") is True:
            target = entry.get("resolved")
            if (
                isinstance(target, str)
                and target
                and "\\" not in target
                and ":" not in target
                and not Path(target).is_absolute()
                and (lock.parent / target).resolve().is_relative_to(root)
            ):
                continue
            yield f"{lock}: {key}: workspace link leaves the repository"
            continue
        digest = entry.get("integrity", "")
        prefix, _, encoded = digest.partition("-") if isinstance(digest, str) else ("", "", "")
        expected_bytes = {"sha256": 32, "sha512": 64}.get(prefix)
        try:
            decoded = base64.b64decode(encoded, validate=True)
        except (ValueError, binascii.Error):
            decoded = b""
        if len(decoded) != expected_bytes or base64.b64encode(decoded).decode() != encoded:
            yield f"{lock}: {key}: missing or malformed integrity"


def test_npm_lockfiles_exempt_only_root_and_in_repo_links_and_reject_missing_or_malformed_integrity(
    tmp_path,
):
    lock = tmp_path / "package-lock.json"
    packages = {"": {}, "node_modules/local": {"link": True, "resolved": "packages/local"}}
    lock.write_text(json.dumps({"lockfileVersion": 3, "packages": packages}), encoding="utf-8")
    assert not list(integrity_errors(lock, tmp_path))
    for entry in (
        {},
        {"integrity": "md5-YQ=="},
        {"integrity": "sha512-$$"},
        {"integrity": "sha256-YQ=="},
        {"link": True, "resolved": "../outside"},
        {"link": True, "resolved": r"..\outside"},
        {"integrity": None},
    ):
        packages["node_modules/bad"] = entry
        lock.write_text(json.dumps({"lockfileVersion": 3, "packages": packages}), encoding="utf-8")
        assert "node_modules/bad" in next(integrity_errors(lock, tmp_path))

    errors = []
    for path in lock_paths():
        file = ROOT / path
        errors.extend(integrity_errors(file, ROOT))
        npmrc = file.with_name(".npmrc")
        if (
            not npmrc.is_file()
            or npmrc.read_text(encoding="utf-8").strip() != "ignore-scripts=true"
        ):
            errors.append(f"{path}: adjacent .npmrc must set ignore-scripts=true")
    assert lock_paths()
    assert not errors, "\n".join(errors)


def shell_violations(source):
    # Join continuations without moving the offsets used for line numbers below.
    joined = re.sub(r"[\\`][ \t]*\n", lambda match: " " * len(match[0]), source)
    for match in SHELL_INSTALL.finditer(joined):
        if not re.search(r"""(?:^|\s|["'])--ignore-scripts(?:$|\s|["'])""", match[1]):
            yield source.count("\n", 0, match.start()) + 1


def string_value(node):
    return node.value if isinstance(node, ast.Constant) and isinstance(node.value, str) else None


def npm_name(node):
    word = node.id if isinstance(node, ast.Name) else string_value(node)
    return word is not None and re.split(r"[/\\]", word)[-1].lower() in {"npm", "npm.cmd", "npmcmd"}


def shell_call(func):
    names = {"call", "check_call", "check_output", "run", "Popen", "system"}
    return (isinstance(func, ast.Attribute) and func.attr in names) or (
        isinstance(func, ast.Name) and func.id in names
    )


def python_violations(source):
    tree = ast.parse(source)
    for node in ast.walk(tree):
        argv = None
        if isinstance(node, (ast.List, ast.Tuple)) and node.elts and npm_name(node.elts[0]):
            argv = node.elts[1:]
        elif (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Attribute)
            and node.func.attr == "_npm"
            and node.args
            and isinstance(node.args[0], (ast.List, ast.Tuple))
        ):
            argv = node.args[0].elts
        if (
            argv
            and string_value(argv[0]) in INSTALL
            and "--ignore-scripts" not in list(map(string_value, argv))
        ):
            yield node.lineno
        if isinstance(node, ast.Call) and shell_call(node.func):
            for arg in filter(string_value, node.args):
                yield from (
                    arg.lineno + offset - 1 for offset in shell_violations(string_value(arg))
                )


def javascript_violations(source):
    for match in JS_INSTALL.finditer(source):
        if not re.search(r"""["']--ignore-scripts["']""", match[1]):
            yield source.count("\n", 0, match.start()) + 1
    for match in re.finditer(r"""\bexec(?:Sync)?\s*\(\s*(["'`])([^\n]*?)\1""", source):
        if list(shell_violations(match[2])):
            yield source.count("\n", 0, match.start()) + 1


def package_script_violations(source):
    for name, command in json.loads(source).get("scripts", {}).items():
        if list(shell_violations(command)):
            yield next(
                index
                for index, line in enumerate(source.splitlines(), 1)
                if json.dumps(name) + ":" in line
            )


def entry_point_violations(path, source):
    suffix = Path(path).suffix
    if suffix == ".py" and (
        path.startswith("ide/")
        or (not Path(path).name.startswith("test_") and "/test/" not in path)
    ):
        yield from python_violations(source)
    elif Path(path).name == "package.json":
        yield from package_script_violations(source)
    elif suffix in {".js", ".cjs", ".mjs", ".ts", ".tsx"}:
        yield from javascript_violations(source)
    elif suffix in {
        ".sh",
        ".bash",
        ".ps1",
        ".yml",
        ".yaml",
        ".cmd",
        ".bat",
        ".md",
    } or source.startswith("#!"):
        yield from shell_violations(source)


def test_all_first_party_code_scripts_runs_and_workflows_disable_npm_lifecycle_scripts():
    for path, command in (
        ("a.py", "subprocess.run((npm, 'i'{flag}))"),
        ("b.py", "subprocess.run('npm ci{shell_flag}', shell=True)"),
        ("ide/vscode/test/test_example.py", "subprocess.run('npm ci{shell_flag}', shell=True)"),
        ("docs/dev/release-gate-7.md", "```sh\n(cd ide/vscode && npm ci{shell_flag})\n```"),
        ("a.sh", "(cd project && npm add pkg{shell_flag})"),
        ("a.ps1", '& "npm.cmd" install{shell_flag}'),
        ("a.yml", "- run: npm ci{shell_flag}"),
        ("a.ts", 'spawnSync(npmCmd, ["install"{flag}])'),
        ("package.json", '{{"scripts": {{"build": "npm ci{shell_flag}"}}}}'),
    ):
        assert list(entry_point_violations(path, command.format(flag="", shell_flag="")))
        assert not list(
            entry_point_violations(
                path, command.format(flag=', "--ignore-scripts"', shell_flag=" --ignore-scripts")
            )
        )
    assert not list(shell_violations('echo "run npm ci first"\n# npm ci\n'))
    paths = (
        path
        for path in tracked()
        if (
            path.startswith(
                (
                    "dreamference/",
                    "scripts/",
                    "runs/",
                    "desktop/",
                    "ide/",
                    "forge/",
                    ".github/scripts/",
                    ".github/workflows/",
                )
            )
            or path in {"install.sh", "install.ps1", "docs/dev/release-gate-7.md"}
        )
        and ".test." not in path
        and not path.startswith("scripts/industry_evals/")
        and path != "scripts/swe_bench_extra_bench.py"
        and (
            Path(path).suffix
            in {
                "",
                ".py",
                ".sh",
                ".bash",
                ".ps1",
                ".yml",
                ".yaml",
                ".cmd",
                ".bat",
                ".js",
                ".ts",
                ".tsx",
                ".mjs",
                ".cjs",
                ".md",
            }
            or Path(path).name == "package.json"
        )
    )
    errors = [
        f"{path}:{line}: npm install must pass --ignore-scripts"
        for path in paths
        for line in entry_point_violations(path, (ROOT / path).read_text(encoding="utf-8-sig"))
    ]
    assert not errors, "\n".join(errors)


def test_workflows_and_runs_only_use_the_verified_electron_setup():
    direct_install = re.compile(r"\bnode_modules[/\\]electron[/\\]install\.js\b")
    offenders = [
        f"{path}:{line_number}"
        for path in tracked()
        if path.startswith((".github/workflows/", "runs/"))
        for line_number, line in enumerate(
            (ROOT / path).read_text(encoding="utf-8-sig").splitlines(), 1
        )
        if direct_install.search(line) and not line.lstrip().startswith("#")
    ]
    assert not offenders, "\n".join(offenders)


def test_javascript_ratchet_rejects_unregistered_locks_and_unapproved_raises(tmp_path):
    lock = tmp_path / "package-lock.json"
    lock.write_text(json.dumps({"packages": {"": {}, "node_modules/added": {}}}), encoding="utf-8")
    baseline = tmp_path / "baseline.json"
    baseline.write_text('{"javascript":{"package-lock.json":0}}', encoding="utf-8")
    subprocess.run(["git", "init", "-q", tmp_path], check=True)
    subprocess.run(["git", "-C", tmp_path, "add", "package-lock.json"], check=True)
    tool = ROOT / "scripts/dependency_counts.py"

    def run(*flags):
        return subprocess.run(
            [sys.executable, tool, "--baseline", baseline, *flags],
            cwd=tmp_path,
            text=True,
            capture_output=True,
            check=False,
        )

    result = run()
    assert result.returncode == 1
    assert "0 -> 1 (+1)" in result.stderr and "node_modules/added" in result.stderr
    for flags in (
        (),
        ("--allow-raise",),
        ("--allow-raise", "--approval", "invented-owner-approval"),
    ):
        assert run("--update-baseline", *flags).returncode != 0
        assert json.loads(baseline.read_text()) == {"javascript": {"package-lock.json": 0}}

    baseline.write_text('{"javascript":{"package-lock.json":2}}', encoding="utf-8")
    assert run("--update-baseline").returncode == 0
    assert json.loads(baseline.read_text()) == {"javascript": {"package-lock.json": 1}}
    baseline.write_text('{"javascript":{}}', encoding="utf-8")
    assert "unregistered lockfile: package-lock.json" in run().stderr
    assert subprocess.run([sys.executable, tool], cwd=ROOT, check=False).returncode == 0


def test_javascript_raise_uses_owner_record_from_upstream(tmp_path):
    subprocess.run(["git", "init", "-q", tmp_path], check=True)

    def git(*args):
        return subprocess.check_output(["git", "-C", tmp_path, *args], text=True).strip()

    lock = tmp_path / "package-lock.json"
    initial = {"packages": {"": {}}}
    lock.write_text(json.dumps(initial), encoding="utf-8")
    baseline = tmp_path / "tests/dependency_counts_baseline.json"
    baseline.parent.mkdir()
    baseline.write_text('{"javascript":{"package-lock.json":0}}', encoding="utf-8")
    approval = {
        "reference": "decision-5564",
        "path": "package-lock.json",
        "old_count": 0,
        "new_count": 1,
        "date": "2027-01-01",
        "reason": "Fixture approval",
        "authority": "owner",
    }
    ledger = tmp_path / ".github/dependency-count-approvals.json"
    ledger.parent.mkdir()
    ledger.write_text(
        json.dumps(
            [
                dict(approval, authority="lead", reference="lead-only"),
                dict(approval, new_count=2, reference="different-count"),
                dict(approval, path="elsewhere/package-lock.json", reference="different-path"),
                approval,
            ]
        ),
        encoding="utf-8",
    )
    git("add", ".")
    git(
        "-c",
        "user.name=example-bot",
        "-c",
        "user.email=bot@example.org",
        "commit",
        "-qm",
        "Fixture",
    )
    git("update-ref", "refs/remotes/origin/next/0.9.13", "HEAD")
    lock.write_text(json.dumps({"packages": {"": {}, "node_modules/added": {}}}), encoding="utf-8")

    def update(reference):
        return subprocess.run(
            [
                sys.executable,
                ROOT / "scripts/dependency_counts.py",
                "--update-baseline",
                "--allow-raise",
                "--approval",
                reference,
            ],
            cwd=tmp_path,
            text=True,
            capture_output=True,
            check=False,
        )

    ledger.write_text(json.dumps([dict(approval, reference="self-entered")]), encoding="utf-8")
    for reference in ("lead-only", "different-count", "different-path", "self-entered"):
        assert update(reference).returncode == 1
    baseline.write_text('{"javascript":{"package-lock.json":1}}', encoding="utf-8")
    assert "ceiling 0 -> 1" in update("decision-5564").stderr
    baseline.write_text('{"javascript":{"package-lock.json":0}}', encoding="utf-8")
    assert update("decision-5564").returncode == 0
    assert json.loads(baseline.read_text()) == {
        "javascript": {"package-lock.json": 1},
        "approvals": [approval],
    }


def test_javascript_counts_accept_an_archive_without_approvals(tmp_path):
    baseline = tmp_path / "tests/dependency_counts_baseline.json"
    baseline.parent.mkdir()
    baseline.write_text('{"javascript":{"package-lock.json":0}}', encoding="utf-8")
    (tmp_path / "package-lock.json").write_text('{"packages":{"":{}}}', encoding="utf-8")
    result = subprocess.run(
        [sys.executable, ROOT / "scripts/dependency_counts.py"],
        cwd=tmp_path,
        text=True,
        capture_output=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr


def test_javascript_approval_chain_requires_a_base_and_verbatim_owner_records(tmp_path):
    baseline = tmp_path / "tests/dependency_counts_baseline.json"
    baseline.parent.mkdir()
    baseline.write_text('{"javascript":{"package-lock.json":0}}', encoding="utf-8")
    lock = tmp_path / "package-lock.json"
    lock.write_text('{"packages":{"":{}}}', encoding="utf-8")
    tool = ROOT / "scripts/dependency_counts.py"

    def run(*flags):
        return subprocess.run(
            [sys.executable, tool, *flags],
            cwd=tmp_path,
            text=True,
            capture_output=True,
            check=False,
        )

    subprocess.run(["git", "init", "-q", tmp_path], check=True)
    first = {
        "reference": "fixture-first",
        "path": "package-lock.json",
        "old_count": 0,
        "new_count": 1,
        "date": "2027-01-01",
        "reason": "First fixture addition",
        "authority": "owner",
    }
    second = dict(first, reference="fixture-second", old_count=1, new_count=2)
    ledger = tmp_path / ".github/dependency-count-approvals.json"
    ledger.parent.mkdir()
    ledger.write_text(json.dumps([first, second]), encoding="utf-8")
    subprocess.run(["git", "add", "."], cwd=tmp_path, check=True)
    subprocess.run(
        [
            "git",
            "-c",
            "user.name=example-bot",
            "-c",
            "user.email=bot@example.org",
            "commit",
            "-qm",
            "Fixture base",
        ],
        cwd=tmp_path,
        check=True,
    )
    lock.write_text(
        '{"packages":{"":{},"node_modules/one":{},"node_modules/two":{}}}', encoding="utf-8"
    )

    def record(*approvals):
        baseline.write_text(
            json.dumps({"javascript": {"package-lock.json": 2}, "approvals": approvals}),
            encoding="utf-8",
        )

    record(first, second)
    missing = run()
    assert missing.returncode == 1 and "--base-ref" in missing.stderr
    accepted = run("--base-ref", "HEAD")
    assert accepted.returncode == 0, accepted.stderr
    for approvals in ((second,), (second, first), (first, dict(second, reason="Local edit"))):
        record(*approvals)
        refused = run("--base-ref", "HEAD")
        assert refused.returncode == 1, refused.stderr


def test_electron_archive_is_checked_against_the_pinned_sha256(tmp_path):
    node = shutil.which("node")
    if not node:
        pytest.skip("Node is required for the local Electron archive fixture")
    archive = tmp_path / "electron.zip"
    verifier = ROOT / "desktop/electron/scripts/setup-electron.cjs"
    check = """
const { verifyArchive } = require(process.argv[1]);
verifyArchive(process.argv[2], process.argv[3]).catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
"""
    pinned_sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    command = [Path(node).resolve(), "-e", check, verifier, archive, pinned_sha256]
    archive.write_bytes(b"abc")
    assert subprocess.run(command, check=False).returncode == 0
    archive.write_bytes(b"abcd")
    rejected = subprocess.run(command, text=True, capture_output=True, check=False)
    assert rejected.returncode == 1 and "SHA-256 mismatch" in rejected.stderr


def test_real_desktop_install_does_not_run_postinstall(tmp_path, monkeypatch):
    from dreamference.chat import desktop_runner

    if not shutil.which("npm"):
        pytest.skip("npm is required for the local lifecycle fixture")
    ui = tmp_path / "ui"
    ui.mkdir()
    package = ui / "package.json"
    package.write_text(
        json.dumps(
            {
                "name": "lifecycle-fixture",
                "version": "1.0.0",
                "scripts": {
                    "postinstall": "node -e \"require('fs').writeFileSync('sentinel','ran')\""
                },
            }
        ),
        encoding="utf-8",
    )
    lock = {
        "name": "lifecycle-fixture",
        "version": "1.0.0",
        "lockfileVersion": 3,
        "packages": {"": {}},
    }
    # A local dependency makes npm create node_modules without needing the registry.
    dependency = tmp_path / "dependency"
    dependency.mkdir()
    manifest = dependency / "package.json"
    manifest.write_text('{"name":"fixture-dep","version":"1.0.0"}', encoding="utf-8")
    archive = ui / "fixture-dep.tgz"
    with tarfile.open(archive, "w:gz") as tar:
        tar.add(manifest, arcname="package/package.json")
    deps = {"fixture-dep": "file:fixture-dep.tgz"}
    contents = json.loads(package.read_text())
    contents["dependencies"] = deps
    package.write_text(json.dumps(contents), encoding="utf-8")
    lock["packages"] = {
        "": {"dependencies": deps},
        "node_modules/fixture-dep": {"version": "1.0.0", "resolved": "file:fixture-dep.tgz"},
    }
    (ui / "package-lock.json").write_text(json.dumps(lock), encoding="utf-8")
    monkeypatch.setattr(desktop_runner, "UI_DIR", ui)
    monkeypatch.setattr(desktop_runner, "ELECTRON_DIR", ui)
    assert desktop_runner.DesktopRunner.install_packages()
    assert (ui / "node_modules/fixture-dep/package.json").is_file()
    assert not (ui / "sentinel").exists()
