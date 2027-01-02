"""Check, before anything is built, that a release's jobs build every file it must carry.

The release job checks its files against the previous release's and a list of required names, after
hours of builds: a required file that no job builds is found only then (0.9.11, run 51446428378: the
Windows sidecar archive). ``release.yml`` runs this in its first job. It reads from the build
workflows and packing scripts which files this dispatch will build, writes a placeholder for each
one, and runs the release job's own step "Check the assets against the previous release" over them.
That step stays the only list of what a release must carry.

Usage: release_asset_plan.py --version V [--skip-release-notes true] [--mode shadow]
with INPUTS (the dispatch's inputs as JSON), GH_TOKEN and GITHUB_REPOSITORY in the environment.

The mode is the repository variable ``RELEASE_ASSET_PLAN``. ``live`` stops the run on a missing file,
``off`` checks nothing, and ``shadow`` (the default, also for an empty or unknown value) prints a
warning with what ``live`` would have done. Standard library only.
"""

import argparse
import ast
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from collections.abc import Mapping
from pathlib import Path

import advisor_spark_stage
import mac_clients_stage
import mac_engine_stage
import release_asset_check

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ".github/workflows"
CHECK_STEP = "Check the assets against the previous release"
OFF, SHADOW, LIVE = "off", "shadow", "live"
_TIMEOUT = 120
_EXPRESSION = re.compile(r"\$\{\{\s*(.*?)\s*\}\}")
_MAC_ENGINE = "ragon-engine-macos-arm64-{}.tar.gz"
_TRUE = "true"

# The text each job makes its files with: a file is planned only while its text stands in the job.
_WHEEL = "python -m build"
_FIT = "scripts/fit_embed.py"
_NOTES = "dist/ragon-$VERSION-release-notes.json"
_SUMS = '> "ragon-$target.sha256sums"'
_PLUGINS = "verify dist/plugins-mirror.tar.zst"
_DEB = "desktop/electron/out/make/deb/*/*.deb"
_WINDOWS_PACK = "package_ragon.py"
_WINDOWS_ENGINE = "ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip"
# The value of release.yml's windows_x64_runner that keeps the release off the box.
_HOSTED_RUNNER = "github"
_WINDOWS_SETUP = "Ragon-Setup-$env:RAGON_VERSION-"
_WITHOUT_ARM_APP = "0.9.12"
# The list of the files in the Windows app, which the set-up of update rollback compares it with.
_WINDOWS_APP_LIST = "windows-app-files.ps1 -Folder"
_WINDOWS_SIDECARS = "ragon-sidecars-$version-windows-x86_64.zip"
_IDE_EXTENSION = 'cp -- "${packed[0]}" ../../out/ragon-vscode/'
_IDE_SUMS = "ragon-vscode.sha256sums"
# What builds the clients: its BUILDS_ switches say on which systems a command is made.
_BUILDER = "dreamference/runner/codex_branded_builder.py"
_PLATFORM = "sys.platform"
_LINUX_SYSTEM, _MAC_SYSTEM = "linux", "darwin"


class PlanError(Exception):
    """The plan or the check step could not be read from the workflow files."""


def _say(line: str) -> None:
    sys.stdout.write(f"{line}\n")


def _words(text: str, pattern: str) -> list[str]:
    """The words of the first group of ``pattern`` in ``text``, quotes and commas dropped.

    Raises:
        PlanError: when the text has no such list, which would leave files out unseen.
    """
    found = re.search(pattern, text, re.MULTILINE | re.DOTALL)
    if not found:
        raise PlanError(f"a packing script has no list like {pattern}")
    return re.findall(r"[\w.-]+", found.group(1))


def _strings(node: ast.AST) -> list[str]:
    return [
        n.value for n in ast.walk(node) if isinstance(n, ast.Constant) and isinstance(n.value, str)
    ]


def _asked_systems(test: ast.AST) -> set[str] | None:
    """The systems of ``sys.platform.startswith(...)`` or ``sys.platform in (...)``; else None."""
    match test:
        case ast.Call(func=ast.Attribute(value=asked, attr="startswith")):
            pass
        case ast.Compare(left=asked, ops=[ast.In()]):
            pass
        case _:
            return None
    return set(_strings(test)) if ast.unparse(asked) == _PLATFORM else None


def _guarded_systems(method: ast.FunctionDef) -> set[str] | None:
    """The systems of a method's ``if not sys.platform...: return``; None without one."""
    for statement in method.body:
        match statement:
            case ast.If(test=ast.UnaryOp(op=ast.Not(), operand=test), body=[ast.Return()]):
                return _asked_systems(test)
    return None


def _built_on(builder: str) -> dict[str, set[str]]:
    """The systems each command is built on, as the builder itself decides it.

    A command ``X_BIN_NAME`` has the switch ``BUILDS_X``. Those in ``X_BIN_NAMES`` have none: the
    method that builds them returns early on the other systems.
    """
    tree = ast.parse(builder)
    values = {
        node.target.id: node.value
        for node in tree.body
        if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name) and node.value
    }
    found = [
        (values.get(f"{name.removeprefix('BUILDS_')}_BIN_NAME"), _asked_systems(value))
        for name, value in values.items()
        if name.startswith("BUILDS_")
    ]
    for method in (node for node in ast.walk(tree) if isinstance(node, ast.FunctionDef)):
        used = {node.id for node in ast.walk(method) if isinstance(node, ast.Name)}
        lists = [name for name in values if name.endswith("_BIN_NAMES") and name in used]
        found += [(values[name], _guarded_systems(method)) for name in lists]
    return {
        command: systems
        for commands, systems in found
        if commands is not None and systems is not None
        for command in _strings(commands)
    }


class _Sources:
    """The files that say what a release builds, under one checkout."""

    def __init__(self, root: Path) -> None:
        self.root = root

    def text(self, path: str) -> str:
        """A file's text without its comment lines, empty when the file is gone."""
        file = self.root / path
        if not file.is_file():
            return ""
        lines = file.read_text(encoding="utf-8").splitlines()
        return "\n".join(line for line in lines if not line.lstrip().startswith("#"))

    def called(self, workflow: str, caller: str) -> str:
        """The text of a workflow that ``caller`` calls, empty when it does not."""
        uses = rf"^\s+uses: \./{re.escape(WORKFLOWS)}/{re.escape(workflow)}\s*$"
        if not re.search(uses, self.text(f"{WORKFLOWS}/{caller}"), re.MULTILINE):
            return ""
        return self.text(f"{WORKFLOWS}/{workflow}")


def _python_files(build: str, version: str, skip_notes: bool) -> set[str]:
    names = set(re.findall(r"^\s+cp (install\.\w+) dist/", build, re.MULTILINE))
    if _WHEEL in build:
        spelled = release_asset_check._pep440(version)
        names |= {f"dreamference-{spelled}-py3-none-any.whl", f"dreamference-{spelled}.tar.gz"}
    if _FIT in build:
        names |= {"fit.sh", "fit.ps1"}
    if not skip_notes and _NOTES in build:
        names.add(f"ragon-{version}-release-notes.json")
    return names


def _primary_files(build: str, target: str) -> set[str]:
    """What the ``ragon`` job packs, in release-build.yml itself."""
    names = {f"{n}-{target}.gz" for n in re.findall(r'> "dist/([\w-]+)-\$target\.gz"', build)}
    names |= set(re.findall(r"dist/(THIRD-PARTY-[\w-]+\.txt)", build))
    if _SUMS in build:
        names.add(f"ragon-{target}.sha256sums")
    if _PLUGINS in build:
        names.add("plugins-mirror.tar.zst")
    return names


def _debs(build: str, version: str, inputs: Mapping[str, object]) -> set[str]:
    if _DEB not in build:
        return set()
    arches = ["amd64"]
    if str(inputs["desktop_runner"]).endswith("-arm"):
        arches = ["arm64", "amd64"] if inputs["build_clients"] else ["arm64"]
    spelled = release_asset_check._deb_published(version)
    return {f"ragon_{spelled}_{arch}.deb" for arch in arches}


def _client_files(sources: _Sources, version: str, inputs: Mapping[str, object]) -> set[str]:
    """The Linux and Mac clients and the Mac dmgs, built by this run or staged by the pin."""
    pin_file = sources.root / ".github/release-clients-macos.json"
    pin = json.loads(pin_file.read_text(encoding="utf-8")) if pin_file.is_file() else None
    decided = mac_clients_stage.decide(pin, version, str(inputs["mac_clients"]))
    names = set()
    if sources.called("build-clients.yml", "release-build.yml"):
        script = sources.text("scripts/package_ragon.sh")
        everywhere = _words(script, r"^names=\((.*?)\)")
        where_built = _words(script, r"^for name in (ragon-docs .*?); do")
        built_on = _built_on(sources.text(_BUILDER))
        unknown = [name for name in where_built if name not in built_on]
        if unknown:
            raise PlanError(f"{_BUILDER} does not say where {', '.join(unknown)} is built")
        for target in decided["targets"]:
            system = _LINUX_SYSTEM if target == mac_clients_stage.LINUX else _MAC_SYSTEM
            more = [name for name in where_built if system in built_on[name]]
            names |= {f"{name}-{target}.gz" for name in [*everywhere, *more]}
            names.add(f"ragon-{target}.sha256sums")
    if inputs["build_mac_preview"] and sources.called("mac-preview.yml", "release-build.yml"):
        names |= {mac_clients_stage.dmg(version, arch) for arch in decided["arches"]}
    if decided["staged"]:
        staged = set(pin["files"])
        if not inputs["build_mac_preview"]:
            staged = {name for name in staged if not name.endswith(".dmg")}
        names |= staged
    return names


def _windows_files(sources: _Sources, version: str, inputs: Mapping[str, object]) -> set[str]:
    windows = sources.called("windows.yml", "release-build.yml")
    names = set()
    if _WINDOWS_PACK in windows:
        script = sources.text(".github/scripts/package_ragon.py")
        tuples = ("REQUIRED", "OPTIONAL", "WINDOWS_REQUIRED", "WINDOWS_ONLY")
        commands = [n for t in tuples for n in _words(script, rf"^{t} = \((.*?)\)")]
        for target in set(
            re.findall(r"^\s+target: ([\w-]+-pc-windows-msvc)$", windows, re.MULTILINE)
        ):
            names |= {f"{command}-{target}.gz" for command in commands}
            names.add(f"ragon-{target}.sha256sums")
    # windows.yml's engine job runs only with a runner for it: the one named, or the box. Whether the
    # box's repository variable is set is not known here.
    engine = (
        inputs.get("windows_engine_runner") or inputs.get("windows_x64_runner") != _HOSTED_RUNNER
    )
    if _WINDOWS_ENGINE in windows and engine:
        names.add(f"ragon-engine-{version}-windows-gfx1151.zip")
        names.add("ragon-engine-windows-gfx1151.sha256sums")
    if _WINDOWS_SETUP in windows:
        arches = set(re.findall(r'"arch":"(arm64|x64)"', windows))
        # windows.yml leaves the app for Windows on Arm out of this version.
        if version == _WITHOUT_ARM_APP:
            arches.discard("arm64")
        names |= {f"Ragon-Setup-{version}-{arch}.exe" for arch in arches}
        if _WINDOWS_APP_LIST in windows:
            names |= {f"ragon-desktop-{version}-windows-{arch}.files" for arch in arches}
    if _WINDOWS_SIDECARS in sources.called("windows-sidecars.yml", "windows.yml"):
        names.add(f"ragon-sidecars-{version}-windows-x86_64.zip")
        names.add("ragon-sidecars-windows-x86_64.sha256sums")
    return names


def _ide_files(sources: _Sources, version: str, inputs: Mapping[str, object]) -> set[str]:
    if not inputs.get("build_ide_extension"):
        return set()
    extension = sources.called("ide-extension.yml", "release-build.yml")
    names = {f"ragon-vscode-{version}.vsix"} if _IDE_EXTENSION in extension else set()
    return names | ({_IDE_SUMS} if f"> {_IDE_SUMS}" in extension else set())


def planned_assets(
    root: Path, version: str, inputs: Mapping[str, object], skip_notes: bool = False
) -> set[str]:
    """The files the jobs of this dispatch build, by the name the release would give them.

    Args:
        root: the checkout to be released.
        version: the version, without a ``v``.
        inputs: the inputs of ``release.yml``.
        skip_notes: whether the release goes out without its own notes.
    """
    sources = _Sources(root)
    build = sources.called("release-build.yml", "release.yml")
    names = _python_files(build, version, skip_notes)
    if inputs["build_ragon"]:
        machine = "aarch64" if str(inputs["ragon_runner"]).endswith("-arm") else "x86_64"
        names |= _primary_files(build, f"{machine}-unknown-linux-gnu")
        advisor_pin = root / ".github/release-advisor-spark.json"
        if machine == "aarch64" and advisor_pin.is_file():
            names.add(advisor_spark_stage.load_pin(advisor_pin)["asset"])
        if inputs["build_desktop"]:
            names |= _debs(build, version, inputs)
    if inputs["build_clients"]:
        names |= _client_files(sources, version, inputs)
    if inputs["build_windows"]:
        names |= _windows_files(sources, version, inputs)
    elif inputs["prerelease"]:
        # release.yml's step "Leave the Windows scripts out of a Linux and Mac pre-release".
        names = {name for name in names if not name.endswith(".ps1")}
    names |= _ide_files(sources, version, inputs)
    engine_pin = root / ".github/release-engine-macos.json"
    staged = engine_pin.is_file() and mac_engine_stage.load_pin(engine_pin)["version"] == version
    if staged or sources.called("mac-engine.yml", "release-build.yml"):
        names.add(_MAC_ENGINE.format(version))
    if inputs["build_desk"]:
        desk = sources.called("desk-bundles.yml", "release-build.yml")
        for target in re.findall(r"^\s+- target: ([\w-]+)$", desk, re.MULTILINE):
            # The release job leaves out the archive of a target it has no client for.
            if f"ragon-{target}.sha256sums" in names:
                names.add(f"ragon-desk-{target}.tar.zst")
    return names


def check_step(workflow: str) -> tuple[dict[str, str], str]:
    """The release job's asset check in release.yml's text: its environment and its bash."""
    lines = workflow.splitlines()
    try:
        start = next(i for i, line in enumerate(lines) if line.strip() == f"- name: {CHECK_STEP}")
    except StopIteration:
        raise PlanError(f'release.yml has no step "{CHECK_STEP}"') from None
    indent = len(lines[start]) - len(lines[start].lstrip())
    body = []
    for line in lines[start + 1 :]:
        if line.strip() and len(line) - len(line.lstrip()) <= indent:
            break
        body.append(line[indent + 2 :])
    blocks: dict[str, list[str]] = {}
    for line in body:
        if line and not line.startswith((" ", "#")):
            block = blocks.setdefault(line, [])
        elif blocks:
            block.append(line[2:])
    pairs = (line.partition(":") for line in blocks.get("env:", []) if not line.startswith("#"))
    env = {name: value.strip() for name, _, value in pairs if name}
    script = blocks.get("run: |")
    if not script:
        raise PlanError(f'the step "{CHECK_STEP}" has no "run: |" block')
    return env, "\n".join(script) + "\n"


def _fill(text: str, values: Mapping[str, str]) -> str:
    """The text with each ``${{ }}`` expression replaced by its value, as GitHub does."""

    def value(match: re.Match) -> str:
        if match.group(1) not in values:
            raise PlanError(f"the asset check uses {match.group(0)}, which has no value here")
        return values[match.group(1)]

    return _EXPRESSION.sub(value, text)


def _run_asset_check(
    root: Path,
    work: Path,
    version: str,
    inputs: Mapping[str, object],
    skip_notes: bool,
    timeout: int | None = _TIMEOUT,
) -> subprocess.CompletedProcess:
    """Execute the published inventory rule with its real workflow environment."""
    env, script = check_step((root / WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
    values = {
        f"inputs.{name}": json.dumps(value) if isinstance(value, bool) else str(value)
        for name, value in inputs.items()
    }
    values["needs.validate.outputs.skip_release_notes"] = json.dumps(skip_notes)
    values["github.token"] = os.environ.get("GH_TOKEN", "")
    filled = {name: _fill(value, values) for name, value in env.items()}
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", _fill(script, values)],
        cwd=work,
        env={**os.environ, **filled, "VERSION": version},
        capture_output=True,
        text=True,
        timeout=timeout,
        check=False,
    )


def run_check(
    root: Path, version: str, inputs: Mapping[str, object], skip_notes: bool, names: set[str]
) -> subprocess.CompletedProcess:
    """Run the release job's asset check over a placeholder file for each name.

    Raises:
        PlanError: when the step is not in release.yml or uses a value unknown here.
    """
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        (work / "source").symlink_to(root.resolve())
        (work / "artifacts").mkdir()
        sums = []
        for name in sorted(names):
            (work / "artifacts" / name).write_text(name, encoding="utf-8")
            sums.append(f"{hashlib.sha256(name.encode()).hexdigest()}  {name}\n")
        (work / "SHA256SUMS").write_text("".join(sums), encoding="utf-8")
        for more in (".sig", ".digest", ".digest.sig"):
            (work / f"SHA256SUMS{more}").write_text("placeholder", encoding="utf-8")
        return _run_asset_check(root, work, version, inputs, skip_notes)


def _problem(root: Path, version: str, skip_notes: bool) -> str:
    """What is wrong with the plan of this dispatch, empty when nothing is."""
    inputs = json.loads(os.environ["INPUTS"])
    names = planned_assets(root, version, inputs, skip_notes)
    done = run_check(root, version, inputs, skip_notes, names)
    _say(f"This dispatch builds {len(names)} release files by its workflow files.")
    if done.returncode == 0:
        # A warning here is the check's own (allow_fewer_assets names what is missing).
        _say(done.stdout.strip())
        return ""
    # The check's words, without its annotation mark: this script decides warning or error.
    said = " ".join((done.stdout + done.stderr).replace("::error::", "").split())
    return f"The release's asset check would refuse what this dispatch builds: {said}"


def main(argv: list[str] | None = None) -> int:
    """Run the check; exit 1 in ``live`` when a file is missing or the plan cannot be made."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True)
    parser.add_argument("--skip-release-notes", default="false")
    parser.add_argument("--mode", default=SHADOW)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--promotion-directory", type=Path)
    args = parser.parse_args(argv)
    if args.promotion_directory:
        # The release step uses find -type f. Present regular files without copying large downloads.
        directory = args.promotion_directory
        inputs: dict[str, object] = dict.fromkeys(
            ("build_windows", "build_desktop", "build_ragon", "build_clients"), True
        )
        inputs.update(desktop_runner="ubuntu-24.04-arm", prerelease=False, allow_fewer_assets=False)
        with tempfile.TemporaryDirectory(dir=directory) as folder:
            work = Path(folder)
            (work / "source").symlink_to(args.root.resolve())
            artifacts = work / "artifacts"
            artifacts.mkdir()
            for asset in (directory / "assets").iterdir():
                (artifacts / asset.name).hardlink_to(asset)
            for name in (
                "SHA256SUMS",
                "SHA256SUMS.sig",
                "SHA256SUMS.digest",
                "SHA256SUMS.digest.sig",
            ):
                (work / name).hardlink_to(directory / name)
            done = _run_asset_check(args.root, work, args.version, inputs, False, timeout=None)
        _say(done.stdout + done.stderr)
        return done.returncode
    mode = args.mode if args.mode in (OFF, SHADOW, LIVE) else SHADOW
    if mode == OFF:
        _say("RELEASE_ASSET_PLAN is off: the files to be built were not checked.")
        return 0
    try:
        problem = _problem(args.root, args.version, args.skip_release_notes == _TRUE)
    except (
        PlanError,
        KeyError,
        ValueError,
        OSError,
        SystemExit,
        subprocess.SubprocessError,
    ) as error:
        problem = f"The files to be built could not be checked: {type(error).__name__}: {error}"
    if not problem:
        return 0
    if mode == LIVE:
        _say(f"::error::{problem}")
        return 1
    _say(f"::warning::{problem} Shadow: the run goes on; live would have stopped it here.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
