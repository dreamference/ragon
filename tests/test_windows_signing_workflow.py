"""The Windows signing check runs the release's own steps, with no secret and nowhere but on a clean runner."""

import gzip
import hashlib
import importlib.util
import itertools
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "windows-signing.yml"
SCRIPT = ROOT / ".github" / "scripts" / "windows_desktop_step.py"
STEPS = ("Sign and verify packaged desktop programs", "Installer")
DOWNLOAD_STEP = "The published programs and the desktop app around them"
TARGET = "x86_64-pc-windows-msvc"


@pytest.fixture(scope="module")
def helper():
    spec = importlib.util.spec_from_file_location("windows_desktop_step", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("name", STEPS)
def test_the_check_takes_the_releases_step_with_the_arch_filled_in_and_no_secret(helper, name):
    script, env = helper.desktop_step(name, "x64")
    assert "release/sign-windows.ps1" in script and "x64" in script and "${{" not in script
    assert env == {"WINDOWS_SIGNING_TIMESTAMP_URL": "http://timestamp.digicert.com"}
    assert f"'{name}'" in WORKFLOW.read_text(encoding="utf-8")


def test_a_renamed_step_or_an_unknown_expression_stops_the_check(helper, tmp_path, monkeypatch):
    with pytest.raises(SystemExit, match="no single pwsh step"):
        helper.desktop_step("Installer of old", "x64")
    changed = tmp_path / "windows.yml"
    changed.write_text(helper.WINDOWS_YML.read_text(encoding="utf-8").replace(
        '"/DARCH=${{ matrix.arch }}"', '"/DARCH=${{ matrix.target }}"'), encoding="utf-8")  # fmt: skip
    monkeypatch.setattr(helper, "WINDOWS_YML", changed)
    with pytest.raises(SystemExit, match="does not know"):
        helper.desktop_step("Installer", "x64")


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in pwsh is a shell script")
def test_the_steps_exit_code_and_the_callers_certificate_get_through(tmp_path):
    pwsh = tmp_path / "pwsh"
    pwsh.write_text(
        '#!/bin/sh\necho "$WINDOWS_SIGNING_PFX $WINDOWS_SIGNING_TIMESTAMP_URL"\ncat "$3"\nexit 7\n'
    )
    pwsh.chmod(pwsh.stat().st_mode | stat.S_IXUSR)
    env = {
        **os.environ,
        "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}",
        "WINDOWS_SIGNING_PFX": "given",
    }
    result = subprocess.run(
        [sys.executable, str(SCRIPT), "Installer", "x64"], env=env, capture_output=True, text=True
    )
    assert result.returncode == 7, result.stderr
    assert (
        "given http://timestamp.digicert.com" in result.stdout and "uninstfinalize" in result.stdout
    )


def test_the_check_has_no_secret_and_trusts_its_certificate_on_a_throw_away_runner_only():
    data = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    assert "secrets." not in WORKFLOW.read_text(encoding="utf-8")
    assert data["permissions"] == {"contents": "read"}
    assert [job["runs-on"] for job in data["jobs"].values()] == ["windows-latest"]
    assert "release/sign-windows.ps1" in data[True]["push"]["paths"]


def _bash_executable() -> str | None:
    if sys.platform == "win32":
        git_bash = Path(os.environ.get("PROGRAMFILES", r"C:\Program Files")) / "Git/bin/bash.exe"
        if git_bash.is_file():
            return str(git_bash)
    return shutil.which("bash")


_SHA256SUM_STAND_IN = """\
import hashlib, re, sys
from pathlib import Path

args = sys.argv[1:]
strict = "--strict" in args
if strict:
    args.remove("--strict")
if len(args) != 2 or args[0] != "-c":
    sys.exit(2)
text = sys.stdin.read() if args[1] == "-" else Path(args[1]).read_text(encoding="utf-8")
ok, checked = True, False
for line in text.splitlines():
    match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *](.+)", line)
    if match is None:
        if strict:
            sys.exit(1)
        continue
    checked = True
    digest, name = match.groups()
    path = Path(name)
    if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != digest.lower():
        ok = False
sys.exit(0 if ok and checked else 1)
"""


def _ensure_sha256sum(tools: Path, base_path: str) -> None:
    if shutil.which("sha256sum", path=base_path) is not None:
        return
    helper = tools / "sha256sum.py"
    helper.write_text(_SHA256SUM_STAND_IN, encoding="utf-8", newline="\n")
    tool = tools / "sha256sum"
    tool.write_text(
        f'#!/bin/sh\nexec "{sys.executable}" "{helper}" "$@"\n',
        encoding="utf-8",
        newline="\n",
    )
    tool.chmod(0o755)


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in sha256sum is a shell script")
def test_sha256sum_stand_in_verifies_sha256_digests_strictly(tmp_path):
    tools = tmp_path / "bin"
    tools.mkdir()
    _ensure_sha256sum(tools, str(tools))
    stand_in = tools / "sha256sum"
    archive = tmp_path / "sample.gz"
    archive.write_bytes(b"payload")
    good = hashlib.sha256(b"payload").hexdigest()
    sha1 = hashlib.sha1(b"payload").hexdigest()

    def check(stdin: str) -> int:
        return subprocess.run(
            [str(stand_in), "--strict", "-c", "-"],
            cwd=tmp_path,
            input=stdin,
            capture_output=True,
            text=True,
            check=False,
        ).returncode

    assert check(f"{good}  sample.gz\n") == 0
    assert check(f"{good} *sample.gz\n") == 0
    assert check(f"{'0' * 64}  sample.gz\n") != 0
    assert check(f"{good}  missing.gz\n") != 0
    assert check(f"{sha1}  sample.gz\n") != 0
    assert check("") != 0


@pytest.mark.skipif(_bash_executable() is None, reason="needs bash")
def test_the_published_programs_step_verifies_downloaded_archives_and_skips_desk_bundle(tmp_path):
    bash = _bash_executable()
    assert bash is not None
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["sign"]["steps"]
    script = next(step["run"] for step in steps if step.get("name") == DOWNLOAD_STEP)
    tools = tmp_path / "bin"
    tools.mkdir()
    for name, body in (
        ("python", "#!/bin/sh\nexit 0\n"),
        ("npm", "#!/bin/sh\nexit 0\n"),
        (
            "node",
            '#!/bin/sh\nif [ "$1" = "-p" ]; then echo 0.9.11; fi\nexit 0\n',
        ),
        (
            "gh",
            '#!/bin/sh\nmkdir -p clients\ncp "$FAKE_CLIENTS"/* clients/\n',
        ),
    ):
        tool = tools / name
        tool.write_text(body, encoding="utf-8", newline="\n")
        tool.chmod(0o755)

    programs = {
        f"ragon-{TARGET}.gz": gzip.compress(b"ragon-exe"),
        f"codex-code-mode-host-{TARGET}.gz": gzip.compress(b"host-exe"),
        f"ragon-search-{TARGET}.gz": gzip.compress(b"search-exe"),
        f"codex-windows-sandbox-setup-{TARGET}.gz": gzip.compress(b"setup-exe"),
        f"codex-command-runner-{TARGET}.gz": gzip.compress(b"runner-exe"),
    }
    desk_line = f"{'c0' * 32}  ragon-desk-{TARGET}.tar.zst\n"
    base_sums = (
        "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in programs.items())
        + desk_line
    )

    cases = itertools.count()
    base_path = (
        os.pathsep.join(
            [str(tools), str(Path(bash).parent), str(Path(bash).parents[1] / "usr/bin")]
        )
        if sys.platform == "win32"
        else f"{tools}:/usr/bin:/bin"
    )
    _ensure_sha256sum(tools, base_path)

    def run_step(
        files: dict[str, bytes], sums_text: str
    ) -> tuple[subprocess.CompletedProcess[str], Path]:
        case = tmp_path / f"case-{next(cases)}"
        fake_clients = case / "release"
        fake_clients.mkdir(parents=True)
        for name, data in files.items():
            (fake_clients / name).write_bytes(data)
        (fake_clients / f"ragon-{TARGET}.sha256sums").write_text(
            sums_text, encoding="utf-8", newline="\n"
        )
        work = case / "work"
        (work / "desktop" / "ui").mkdir(parents=True)
        (work / "desktop" / "electron").mkdir(parents=True)
        github_env = case / "github_env"
        done = subprocess.run(
            [bash, "--noprofile", "--norc", "-eo", "pipefail", "-c", script],
            cwd=work,
            env={
                **({k: os.environ[k] for k in ("SYSTEMROOT", "TEMP", "TMP") if k in os.environ}),
                "PATH": base_path,
                "FAKE_CLIENTS": fake_clients.as_posix(),
                "GITHUB_ENV": github_env.as_posix(),
            },
            capture_output=True,
            text=True,
            check=False,
            timeout=60,
        )
        return done, work

    # Published releases append ragon-desk-<target>.tar.zst to ragon-<target>.sha256sums,
    # while windows-signing.yml downloads only *-<target>.gz and the sums file.
    ok, work = run_step(programs, base_sums)
    assert ok.returncode == 0, ok.stderr + ok.stdout
    assert (work / "programs" / "ragon.exe").read_bytes() == b"ragon-exe"
    assert (work / "programs" / "codex-code-mode-host.exe").read_bytes() == b"host-exe"
    assert (work / "programs" / "ragon-search.exe").read_bytes() == b"search-exe"
    assert (work / "desktop" / "electron" / "resources" / "ragon.exe").read_bytes() == b"ragon-exe"
    assert (
        work / "desktop" / "electron" / "resources" / "codex-code-mode-host.exe"
    ).read_bytes() == b"host-exe"
    # Tracker #2788: the app the check packages needs the sandbox's helpers, as the release's does.
    for name in ("codex-windows-sandbox-setup", "codex-command-runner"):
        assert (work / "desktop" / "electron" / "resources" / f"{name}.exe").is_file(), name

    # A corrupted .gz archive is rejected before anything is unpacked.
    tampered = {**programs, f"ragon-search-{TARGET}.gz": gzip.compress(b"tampered")}
    bad_digest, bad_work = run_step(tampered, base_sums)
    assert bad_digest.returncode != 0 and not (bad_work / "programs").exists()

    # A .gz archive listed in the sums file that was not downloaded is rejected (not ignored).
    missing = {k: v for k, v in programs.items() if k != f"ragon-search-{TARGET}.gz"}
    bad_missing, missing_work = run_step(missing, base_sums)
    assert bad_missing.returncode != 0 and not (missing_work / "programs").exists()

    # An extra .gz archive in clients/ not listed in the sums file is rejected before gunzip.
    extra = {**programs, f"unlisted-{TARGET}.gz": gzip.compress(b"unlisted")}
    bad_extra, extra_work = run_step(extra, base_sums)
    assert bad_extra.returncode != 0 and not (extra_work / "programs" / "unlisted.exe").exists()

    # A sums file with no *-<target>.gz entries at all is rejected.
    no_gz, no_gz_work = run_step(programs, desk_line)
    assert no_gz.returncode != 0 and not (no_gz_work / "programs").exists()
