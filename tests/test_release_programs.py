"""Contract tests for the reusable Linux program producer, with no hosted runner."""

import gzip
import hashlib
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"
COMMITS = {"aarch64": "abcd" * 10, "x86_64": "dcba" * 10}
VERSION = "9.8.7"
DISPLAY = "9.8.7+b0123456789ab"
RUN = "1234"
ARCHES = {"aarch64": "ARM64", "x86_64": "X64"}


def _read(name):
    path = WORKFLOWS / name
    assert path.is_file(), f"Missing reusable program workflow: {name}"
    return yaml.load(path.read_text(encoding="utf-8"), Loader=yaml.BaseLoader)


def _action(step):
    return step.get("uses", "").partition("@")[0]


def _shell_lines(step):
    return [
        line.strip()
        for line in step.get("run", "").splitlines()
        if line.strip() and not line.lstrip().startswith("#")
    ]


def _env(workflow, job, step):
    return workflow.get("env", {}) | job.get("env", {}) | step.get("env", {})


def _producer(workflow):
    (name,) = workflow["jobs"]
    job = workflow["jobs"][name]
    assert not ({"needs", "if", "continue-on-error", "strategy", "concurrency"} & job.keys())
    steps = job["steps"]
    builds = [
        i
        for i, step in enumerate(steps)
        if any(re.match(r"ragon-admin codex build\b", line) for line in _shell_lines(step))
    ]
    assert builds == [len(steps) - 3], (
        "Expected compile, pack and upload as consecutive final steps"
    )
    prep, build, pack, upload = steps[:-3], *steps[-3:]
    assert "run" in pack and "uses" not in pack
    assert _action(upload) == "actions/upload-artifact"
    for step in (build, pack, upload):
        assert not ({"if", "continue-on-error", "timeout-minutes"} & step.keys())
    assert upload["with"].get("if-no-files-found") == "error"
    assert upload["with"].get("overwrite", "false") == "false"
    return name, job, prep, build, pack, upload


def _legacy():
    workflow = _read("release-build.yml")
    job = workflow["jobs"]["ragon"]
    steps = job["steps"]
    index = next(i for i, step in enumerate(steps) if step.get("name") == "Build ragon")
    prep = [
        step
        for step in steps[:index]
        if step.get("name") != "Check the privacy patches in the patched source"
    ]
    package = next(step for step in steps if step.get("name") == "Package")
    programs = re.findall(r'gzip \S+ -c "\$bin/([^"]+)"', package["run"])
    assert programs and len(programs) == len(set(programs))
    return workflow, job, prep, steps[index], programs


def test_it_uploads_right_after_the_build():
    workflow = _read("release-programs.yml")
    _, job, prep, _, _, _ = _producer(workflow)
    assert job["runs-on"] == "${{ inputs.ragon_runner }}"
    _, _, old_prep, _, _ = _legacy()
    # Admit only the original setup commands. A slow gate hidden in a renamed step
    # before the build would hold up the upload just as much as one after it.
    assert [_shell_lines(step) for step in prep if "run" in step] == [
        _shell_lines(step) for step in old_prep if "run" in step
    ]
    assert all(not ({"if", "continue-on-error"} & step.keys()) for step in prep)


def test_build_settings_follow_the_existing_release_job():
    workflow = _read("release-programs.yml")
    _, job, prep, build, _, _ = _producer(workflow)
    old, old_job, old_prep, old_build, _ = _legacy()
    old_inputs = old["on"]["workflow_call"]["inputs"]
    inputs = workflow["on"]["workflow_call"]["inputs"]
    keys = ("type", "required", "default")
    for name in ("version", "display_version", "ragon_runner"):
        assert [inputs[name].get(key) for key in keys] == [
            old_inputs[name].get(key) for key in keys
        ]
    assert _shell_lines(build) == _shell_lines(old_build)
    assert _env(workflow, job, build) == _env(old, old_job, old_build)
    assert job["runs-on"] == old_job["runs-on"]
    for actual, prior in zip(
        (step for step in [*prep, build] if "run" in step),
        (step for step in [*old_prep, old_build] if "run" in step),
        strict=True,
    ):
        assert _shell_lines(actual) == _shell_lines(prior)
        assert _env(workflow, job, actual) == _env(old, old_job, prior)
        for key in ("shell", "working-directory"):
            assert actual.get(key) == prior.get(key)
    for action in ("actions/checkout", "actions/setup-node", "actions/setup-python"):
        (actual,) = [step for step in prep if _action(step) == action]
        (prior,) = [step for step in old_prep if _action(step) == action]
        assert actual["uses"] == prior["uses"]
        assert actual.get("with") == prior.get("with")
        assert _env(workflow, job, actual) == _env(old, old_job, prior)


def test_the_workflow_only_accepts_inputs_and_has_read_only_checkout():
    workflow = _read("release-programs.yml")
    name, job, prep, _, _, upload = _producer(workflow)
    (call,) = workflow["on"]
    assert call == "workflow_call"
    interface = workflow["on"][call]
    assert set(interface) == {"inputs", "outputs"}
    assert set(interface["inputs"]) == {
        "version",
        "display_version",
        "ragon_runner",
        "artifact_suffix",
    }
    suffix = interface["inputs"]["artifact_suffix"]
    assert suffix["type"] == "string" and suffix["required"] == "true"
    assert "default" not in suffix
    assert workflow["permissions"] == {"contents": "read"}
    assert not ({"concurrency", "defaults"} & workflow.keys())
    assert not ({"environment", "services", "container", "permissions", "defaults"} & job.keys())

    for step in job["steps"]:
        if "uses" in step:
            assert re.fullmatch(r"[\w./-]+@[0-9a-f]{40}", step["uses"])
        assert not re.search(r"\b(?:secrets\b|github\.token\b)", json.dumps(step))
        assert not re.search(r"\$\{\{\s*inputs\.", step.get("run", ""))
    assert not re.search(r"\b(?:secrets\b|github\.token\b)", json.dumps(workflow.get("env", {})))
    assert not re.search(r"\b(?:secrets\b|github\.token\b)", json.dumps(job.get("env", {})))
    setup = {"actions/checkout", "actions/setup-python", "actions/setup-node", "actions/cache"}
    assert all(_action(step) in setup for step in prep if "uses" in step)
    (checkout,) = [step for step in prep if _action(step) == "actions/checkout"]
    assert set(checkout["with"]) == {"persist-credentials"}
    assert checkout["with"]["persist-credentials"] == "false"
    for name_out, action_out in (
        ("artifact_id", "artifact-id"),
        ("artifact_digest", "artifact-digest"),
    ):
        assert (
            job["outputs"][name_out]
            == "${{ steps." + upload["id"] + ".outputs." + action_out + " }}"
        )
        assert (
            interface["outputs"][name_out]["value"]
            == "${{ jobs." + name + ".outputs." + name_out + " }}"
        )


def _render(value, context):
    def lookup(expression):
        key = expression[1].strip()
        assert key in context, f"Unsupported workflow expression: {key}"
        return str(context[key])

    return re.sub(r"\$\{\{\s*(.*?)\s*\}\}", lookup, value)


def _executable(path, source):
    path.write_text(f"#!{sys.executable}\n" + source, encoding="utf-8")
    path.chmod(0o755)


def _fake_host(root, arch, programs):
    root.mkdir()
    tools = root / "tools"
    tools.mkdir()
    for path in ("home", "tmp", "codex", "dreamference/runner"):
        (root / path).mkdir(parents=True)
    for package in ("dreamference", "dreamference/runner"):
        (root / package / "__init__.py").touch()
    (root / "sitecustomize.py").write_text(
        "import socket\ndef offline(*args, **kwargs):\n"
        "    raise RuntimeError('network disabled in release fixture')\n"
        "socket.socket = socket.getaddrinfo = offline\n",
        encoding="utf-8",
    )
    for path in ("LICENSE", "NOTICE"):
        (root / "codex" / path).write_text(f"fixture {path}\n", encoding="utf-8")
    module = root / "dreamference/runner/codex_branded_builder.py"
    module.write_text(
        "from pathlib import Path\n"
        "class CodexBrandedBuilder:\n"
        "    executable_path = staticmethod(lambda: Path.cwd() / 'built/ragon')\n",
        encoding="utf-8",
    )
    rust = "1.99.0" if arch == "aarch64" else "1.98.0"
    versions = {
        "rustc": f"rustc {rust}",
        "linker": "GNU ld 9.8",
        "libc": "fixture libc 9.7",
        "node": "v99.8.7",
        "python": "Python 3.99.8",
        "image": "fixture-linux 12.34",
    }
    commands = {
        "uname": arch,
        "rustc": versions["rustc"],
        "ld": versions["linker"],
        "cc": versions["linker"],
        "ldd": versions["libc"],
        "getconf": versions["libc"],
        "node": versions["node"],
    }
    for command, output in commands.items():
        _executable(tools / command, f"print({output!r})\n")
    _executable(
        tools / "git",
        "import sys\n"
        "assert sys.argv[1:] in [['rev-parse', 'HEAD'], ['rev-parse', '--verify', 'HEAD']]\n"
        f"print({COMMITS[arch]!r})\n",
    )
    for command in (
        "bash",
        "cat",
        "cp",
        "dirname",
        "find",
        "grep",
        "ls",
        "mkdir",
        "mktemp",
        "mv",
        "rm",
        "sha256sum",
        "sort",
        "stat",
    ):
        (tools / command).symlink_to(shutil.which(command))
    for command in ("python", "python3"):
        _executable(
            tools / command,
            "import os, sys\n"
            f"if sys.argv[1:] in [['--version'], ['-V']]: print({versions['python']!r})\n"
            "else: os.execv(sys.executable, [sys.executable, *sys.argv[1:]])\n",
        )
    _executable(
        tools / "gzip",
        "import os, sys\n"
        "if os.environ.get('BREAK_PACK') == '1' and sys.argv[-1].endswith('/ragon-search'):\n"
        "    sys.exit(7)\n"
        f"os.execv({shutil.which('gzip')!r}, ['gzip', *sys.argv[1:]])\n",
    )
    _executable(
        tools / "ragon-admin",
        "import os, sys\nfrom pathlib import Path\n"
        "assert sys.argv[1:3] == ['codex', 'build']\n"
        "out = Path('built')\nout.mkdir(exist_ok=True)\n"
        f"for name in {programs!r}:\n"
        "    tag = ':'.join(os.environ[k] for k in ('GITHUB_SHA', 'RAGON_VERSION',"
        " 'RAGON_DISPLAY_VERSION', 'GITHUB_RUN_ATTEMPT', 'FIXTURE_ACTOR'))\n"
        "    (out / name).write_bytes(f'{name}:{tag}'.encode())\n",
    )
    return versions


def _run_steps(root, arch, workflow, suffix, *, attempt="1", break_pack=False):
    _, job, _, build, pack, upload = _producer(workflow)
    inputs = workflow["on"]["workflow_call"]["inputs"]
    runner = inputs["ragon_runner"]["default"] if arch == "aarch64" else "ubuntu-24.04"
    display = inputs["display_version"]["default"] if arch == "aarch64" else DISPLAY
    image, version = "fixture-linux", "12.34"
    github = {"sha": COMMITS[arch], "run_id": RUN, "run_attempt": attempt, "workspace": root}
    context = {f"github.{key}": val for key, val in github.items()}
    context.update(
        {
            "inputs.version": VERSION,
            "inputs.display_version": display,
            "inputs.ragon_runner": runner,
            "inputs.artifact_suffix": suffix,
            "runner.arch": ARCHES[arch],
            "runner.os": "Linux",
            "runner.temp": root / "tmp",
        }
    )
    assert _render(job["runs-on"], context) == runner
    env = {f"GITHUB_{key.upper()}": str(val) for key, val in github.items()}
    env.update(
        PATH=str(root / "tools"),
        HOME=str(root / "home"),
        RUNNER_TEMP=str(root / "tmp"),
        RUNNER_ARCH=ARCHES[arch],
        RUNNER_OS="Linux",
        ImageOS=image,
        ImageVersion=version,
        BREAK_PACK=str(int(break_pack)),
        FIXTURE_ACTOR=root.name,
        PYTHONNOUSERSITE="1",
        PYTHONPATH=str(root),
    )
    for step in (build, pack):
        settings = {key: _render(val, context) for key, val in _env(workflow, job, step).items()}
        context.update({f"env.{key}": val for key, val in settings.items()})
        output = root / "tmp" / "output"
        output.write_text("", encoding="utf-8")
        assert step.get("shell", "bash") == "bash" and "working-directory" not in step
        proc = subprocess.run(
            [
                str(root / "tools/bash"),
                "--noprofile",
                "--norc",
                "-eo",
                "pipefail",
                "-c",
                _render(step["run"], context),
            ],
            cwd=root,
            env=env | settings | {"GITHUB_OUTPUT": str(output)},
            capture_output=True,
            text=True,
            timeout=10,
        )
        if proc.returncode:
            assert break_pack and step is pack and proc.returncode == 7, proc.stderr
            return None
        if "id" in step:
            for line in output.read_text(encoding="utf-8").splitlines():
                key, value = line.split("=", 1)
                context[f"steps.{step['id']}.outputs.{key}"] = value
    context.update(
        {f"env.{key}": _render(val, context) for key, val in _env(workflow, job, upload).items()}
    )
    return {key: _render(val, context) for key, val in upload["with"].items()}


def _upload(root, settings, artifacts, *, interrupted=False):
    """Stand-in for the pinned upload action. Failed attempts publish no artifact."""
    files = []
    for pattern in settings["path"].splitlines():
        if pattern.strip():
            relative = (root / pattern.strip()).relative_to(root)
            for match in root.glob(str(relative)):
                files.extend(match.rglob("*") if match.is_dir() else [match])
    files = [file for file in files if file.is_file()]
    if interrupted or not files:
        assert settings["if-no-files-found"] == "error"
        return False
    name = settings["name"]
    assert name not in artifacts or settings.get("overwrite") == "true"
    assert len({file.name for file in files}) == len(files)
    artifacts[name] = {file.name: file.read_bytes() for file in files}
    return True


def _sha(data):
    return hashlib.sha256(data).hexdigest()


@pytest.mark.skipif(sys.platform != "linux", reason="Linux producer shell and tools")
@pytest.mark.parametrize("arch", ARCHES)
def test_upload_contains_the_exact_compiled_programs_and_receipt(tmp_path, arch):
    workflow = _read("release-programs.yml")
    *_, programs = _legacy()
    root = tmp_path / "checkout"
    versions = _fake_host(root, arch, programs)
    settings = _run_steps(root, arch, workflow, "example")
    artifacts = {}
    assert _upload(root, settings, artifacts)
    (files,) = artifacts.values()
    target = f"{arch}-unknown-linux-gnu"
    names = {program: f"{program}-{target}.gz" for program in programs}
    sums_file = f"ragon-{target}.sha256sums"
    assert files.keys() == set(names.values()) | {
        sums_file,
        "build-receipt.json",
        "THIRD-PARTY-LICENSE-codex-cli.txt",
        "THIRD-PARTY-NOTICE-codex-cli.txt",
    }
    for kind in ("LICENSE", "NOTICE"):
        assert files[f"THIRD-PARTY-{kind}-codex-cli.txt"] == (root / "codex" / kind).read_bytes()
    receipt = json.loads(files["build-receipt.json"])
    assert (receipt["commit"], receipt["target"], receipt["version"]) == (
        COMMITS[arch],
        target,
        VERSION,
    )
    assert str(receipt["run_id"]) == RUN and str(receipt["run_attempt"]) == "1"
    for tool, version in versions.items():
        assert version in receipt["tools"][tool]
    sums = [tuple(line.split()) for line in files[sums_file].decode().splitlines()]
    assert sorted(sums) == sorted((_sha(files[name]), name) for name in names.values())
    assert receipt["programs"].keys() == names.keys()
    for program, name in names.items():
        built = (root / "built" / program).read_bytes()
        stamp = "" if arch == "aarch64" else DISPLAY
        assert built == f"{program}:{COMMITS[arch]}:{VERSION}:{stamp}:1:checkout".encode()
        assert gzip.decompress(files[name]) == built
        assert receipt["programs"][program]["raw_sha256"] == _sha(built)
        assert receipt["programs"][program]["packed_sha256"] == _sha(files[name])


@pytest.mark.skipif(sys.platform != "linux", reason="Linux producer shell and tools")
def test_failed_attempts_and_two_calls_keep_artifacts_separate(tmp_path):
    workflow = _read("release-programs.yml")
    *_, programs = _legacy()
    a, b = tmp_path / "alpha", tmp_path / "beta"
    for root in (a, b):
        _fake_host(root, "x86_64", programs)

    assert _run_steps(a, "x86_64", workflow, "first", break_pack=True) is None
    first = _run_steps(a, "x86_64", workflow, "first", attempt="2")
    second = _run_steps(b, "x86_64", workflow, "second", attempt="2")
    prefix = f"ragon-programs-x86_64-unknown-linux-gnu-{RUN}"
    assert (first["name"], second["name"]) == (f"{prefix}-2-first", f"{prefix}-2-second")
    artifacts = {}
    assert not _upload(a, first, artifacts, interrupted=True)
    empty = tmp_path / "empty"
    empty.mkdir()
    empty_settings = first | {"path": first["path"].replace(str(a), str(empty))}
    assert not _upload(empty, empty_settings, artifacts)
    assert artifacts == {}
    assert _upload(b, second, artifacts)
    assert _upload(a, first, artifacts)
    earlier = _run_steps(a, "x86_64", workflow, "first")
    assert earlier["name"] == f"{prefix}-1-first"
    assert _upload(a, earlier, artifacts)
    payload = "ragon-x86_64-unknown-linux-gnu.gz"
    assert gzip.decompress(artifacts[first["name"]][payload]).endswith(b":2:alpha")
    assert gzip.decompress(artifacts[second["name"]][payload]).endswith(b":2:beta")
    assert gzip.decompress(artifacts[earlier["name"]][payload]).endswith(b":1:alpha")


def _run_pack(root, workflow, suffix="example", env_overrides=None):
    _, job, _, _, pack, _ = _producer(workflow)
    inputs = workflow["on"]["workflow_call"]["inputs"]
    runner = inputs["ragon_runner"]["default"]
    github = {"sha": COMMITS["aarch64"], "run_id": RUN, "run_attempt": "1", "workspace": root}
    context = {f"github.{key}": val for key, val in github.items()}
    context.update(
        {
            "inputs.version": VERSION,
            "inputs.display_version": inputs["display_version"]["default"],
            "inputs.ragon_runner": runner,
            "inputs.artifact_suffix": suffix,
            "runner.arch": ARCHES["aarch64"],
            "runner.os": "Linux",
            "runner.temp": root / "tmp",
        }
    )
    settings = {key: _render(val, context) for key, val in _env(workflow, job, pack).items()}
    context.update({f"env.{key}": val for key, val in settings.items()})
    output = root / "tmp" / "pack-output"
    output.write_text("", encoding="utf-8")
    env = {f"GITHUB_{key.upper()}": str(val) for key, val in github.items()}
    env.update(
        PATH=str(root / "tools"),
        HOME=str(root / "home"),
        RUNNER_TEMP=str(root / "tmp"),
        RUNNER_ARCH=ARCHES["aarch64"],
        RUNNER_OS="Linux",
        ImageOS="fixture-linux",
        ImageVersion="12.34",
        PYTHONNOUSERSITE="1",
        PYTHONPATH=str(root),
        GITHUB_OUTPUT=str(output),
    )
    env.update(settings)
    if env_overrides:
        env.update(env_overrides)
    return subprocess.run(
        [
            str(root / "tools/bash"),
            "--noprofile",
            "--norc",
            "-eo",
            "pipefail",
            "-c",
            _render(pack["run"], context),
        ],
        cwd=root,
        env=env,
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )


@pytest.mark.skipif(sys.platform != "linux", reason="Linux producer shell and tools")
def test_pack_refuses_empty_missing_or_mismatched_program_bytes(tmp_path):
    workflow = _read("release-programs.yml")
    *_, programs = _legacy()
    root = tmp_path / "alpha"
    _fake_host(root, "aarch64", programs)
    assert _run_steps(root, "aarch64", workflow, "example") is not None

    search = root / "built" / "ragon-search"
    good_search = search.read_bytes()
    search.write_bytes(b"")
    empty_proc = _run_pack(root, workflow)
    assert empty_proc.returncode != 0 and "empty program: ragon-search" in empty_proc.stderr
    assert not (root / "dist" / "build-receipt.json").exists()
    assert (root / "tmp" / "pack-output").read_text(encoding="utf-8") == ""

    search.unlink()
    missing_proc = _run_pack(root, workflow)
    assert missing_proc.returncode != 0
    assert not (root / "dist" / "build-receipt.json").exists()

    search.write_bytes(good_search)
    real_gzip = shutil.which("gzip")
    _executable(
        root / "tools" / "gzip",
        "import gzip, sys\n"
        "if sys.argv[-1].endswith('/ragon-search'):\n"
        "    sys.stdout.buffer.write(gzip.compress(b'wrong-bytes'))\n"
        "    sys.exit(0)\n"
        f"import os; os.execv({real_gzip!r}, ['gzip', *sys.argv[1:]])\n",
    )
    mismatch_proc = _run_pack(root, workflow)
    assert mismatch_proc.returncode != 0
    assert "does not hold the built ragon-search" in mismatch_proc.stderr
    assert not (root / "dist" / "build-receipt.json").exists()


@pytest.mark.skipif(sys.platform != "linux", reason="Linux producer shell and tools")
def test_pack_refuses_bad_provenance_toolchain_or_suffix(tmp_path):
    workflow = _read("release-programs.yml")
    *_, programs = _legacy()
    root = tmp_path / "beta"
    _fake_host(root, "aarch64", programs)
    assert _run_steps(root, "aarch64", workflow, "example") is not None

    wrong_sha = _run_pack(root, workflow, env_overrides={"GITHUB_SHA": COMMITS["x86_64"]})
    assert wrong_sha.returncode != 0 and "not the run's commit" in wrong_sha.stderr
    assert not (root / "dist" / "build-receipt.json").exists()

    bad_suffix = _run_pack(root, workflow, suffix="../bad")
    assert bad_suffix.returncode != 0 and "artifact_suffix" in bad_suffix.stderr
    assert not (root / "dist" / "build-receipt.json").exists()

    no_image = _run_pack(root, workflow, env_overrides={"ImageVersion": ""})
    assert no_image.returncode != 0 and "ImageVersion is not set" in no_image.stderr
    assert not (root / "dist" / "build-receipt.json").exists()

    _executable(
        root / "tools" / "rustc",
        "import os; print('rustc 1.95.0 pin=' + os.environ.get('RUSTUP_TOOLCHAIN', 'none'))\n",
    )
    trees = ("codex/codex-rs", "ragon-web-rs", "ragon-code-rs", "ragon-docs-rs")
    for tree in trees:
        (root / tree).mkdir(parents=True, exist_ok=True)
        pin = "1.94.0" if tree == "ragon-docs-rs" else "1.95.0"
        (root / tree / "rust-toolchain.toml").write_text(
            f'[toolchain]\nchannel = "{pin}"\n', encoding="utf-8"
        )
    drift = _run_pack(root, workflow)
    assert drift.returncode != 0 and "different Rust toolchains" in drift.stderr
    assert not (root / "dist" / "build-receipt.json").exists()

    (root / "ragon-docs-rs" / "rust-toolchain.toml").write_text(
        '[toolchain]\nchannel = "1.95.0"\n', encoding="utf-8"
    )
    pinned = _run_pack(root, workflow)
    assert pinned.returncode == 0, pinned.stderr
    receipt = json.loads((root / "dist" / "build-receipt.json").read_text(encoding="utf-8"))
    assert "pin=1.95.0" in receipt["tools"]["rustc"]
