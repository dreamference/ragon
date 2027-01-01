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
    r"""(?:^|(?:&&|\|\||[;(]|^\s*(?:-\s*)?run:)\s*|\b(?:then|do)\s+)"""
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
                target
                and not Path(target).is_absolute()
                and (lock.parent / target).resolve().is_relative_to(root)
            ):
                continue
            yield f"{lock}: {key}: workspace link leaves the repository"
            continue
        digest = entry.get("integrity", "")
        prefix, _, encoded = digest.partition("-")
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
    # Join continuations while retaining their newlines for line numbers below.
    joined = re.sub(r"[\\`][ \t]*\n", lambda match: " " * len(match[0]), source)
    for match in SHELL_INSTALL.finditer(joined):
        if not re.search(r"""(?:^|\s|["'])--ignore-scripts(?:$|\s|["'])""", match[1]):
            yield source.count("\n", 0, match.start()) + 1


def string_value(node):
    return node.value if isinstance(node, ast.Constant) and isinstance(node.value, str) else None


def npm_name(node):
    word = node.id if isinstance(node, ast.Name) else string_value(node)
    return word is not None and re.split(r"[/\\]", word)[-1].lower() in {"npm", "npm.cmd", "npmcmd"}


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
        if isinstance(node, ast.Call):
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
    if suffix == ".py" and not Path(path).name.startswith("test_") and "/test/" not in path:
        yield from python_violations(source)
    elif Path(path).name == "package.json":
        yield from package_script_violations(source)
    elif suffix in {".js", ".cjs", ".mjs", ".ts", ".tsx"}:
        yield from javascript_violations(source)
    elif suffix in {".sh", ".bash", ".ps1", ".yml", ".yaml", ".cmd", ".bat"} or source.startswith(
        "#!"
    ):
        yield from shell_violations(source)


def test_all_first_party_code_scripts_runs_and_workflows_disable_npm_lifecycle_scripts():
    for path, command in (
        ("a.py", "subprocess.run((npm, 'i'{flag}))"),
        ("b.py", "subprocess.run('npm ci{shell_flag}', shell=True)"),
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
            or path in {"install.sh", "install.ps1"}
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
        assert run("--update-baseline", *flags).returncode == 1
        assert json.loads(baseline.read_text()) == {"javascript": {"package-lock.json": 0}}

    baseline.write_text('{"javascript":{"package-lock.json":2}}', encoding="utf-8")
    assert run("--update-baseline").returncode == 0
    assert json.loads(baseline.read_text()) == {"javascript": {"package-lock.json": 1}}
    baseline.write_text('{"javascript":{}}', encoding="utf-8")
    assert "unregistered lockfile: package-lock.json" in run().stderr
    assert subprocess.run([sys.executable, tool], cwd=ROOT, check=False).returncode == 0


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
