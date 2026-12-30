"""`ragon-rescue` (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, tracker #1252) is in every client.

It runs as root or SYSTEM when `ragon` cannot start, so a client that lacks it could not be set up, and one
that reached a Mac unsigned would not run there.
"""

import gzip
import importlib.util
import re
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.runner import codex_branded_builder as cbb

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
RESCUE = "ragon-rescue"
CLIENT = ["ragon", "codex-code-mode-host", "ragon-search", "ragon-fetch", "ragon-code"]
# Each Windows build makes these beside `ragon`, and no Windows client goes out without them.
WINDOWS_PROGRAMS = [
    RESCUE,
    "ragon-primary-watchdog",
    "ragon-telemetry-export",
    "ragon-name",
    "ragon-automation-run-one",
    "ragon-profile",
]
POSIX = pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell scripts")


def _module(path: Path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _bin(tmp_path: Path, names: list[str], suffix: str = "") -> Path:
    folder = tmp_path / "bin"
    folder.mkdir(exist_ok=True)
    for name in names:
        path = folder / (name + suffix)
        path.write_text(name)
        path.chmod(0o755)
    return folder


@pytest.mark.parametrize("platform", ["darwin", "win32", "linux"])
def test_the_client_build_of_each_platform_builds_it(platform):
    code = (
        f"import sys, types; sys.platform = {platform!r}\n"
        # Python's own module of a Mac, which urllib imports there.
        "mac = types.SimpleNamespace(_get_proxy_settings=dict, _get_proxies=dict)\n"
        "sys.modules.setdefault('_scproxy', mac)\n"
        "from dreamference.runner import codex_branded_builder as b\n"
        "print(b.BUILDS_RESCUE)"
    )
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, cwd=ROOT)
    if platform == "win32" and sys.platform != "win32" and done.returncode:
        pytest.skip("the builder imports Windows modules there")
    assert done.stdout.strip() == "True", done.stderr


@pytest.mark.parametrize("built", [True, False])
def test_it_is_built_in_the_run_of_the_client_and_installed_beside_it(monkeypatch, tmp_path, built):
    for name in (
        "SIGNAL",
        "DELEGATE",
        "MONITOR",
        "AUTOMATIONS_RUNNER",
        "AUTOMATIONS_CLI",
        "WATCHDOG",
        "EXPORT",
        "NAME",
        "PROFILE",
    ):
        monkeypatch.setattr(cbb, f"BUILDS_{name}", False)
    monkeypatch.setattr(cbb, "IS_WINDOWS", False)
    monkeypatch.setattr(cbb, "EXE_SUFFIX", "")
    monkeypatch.setattr(cbb, "BUILDS_RESCUE", built)
    command, names = [], []
    cbb.CodexBrandedBuilder._add_extra_binaries(command, names, {})
    assert command == (["-p", "ragon-update-rollback", "--bin", RESCUE] if built else [])
    assert names == ([(RESCUE, RESCUE)] if built else [])
    # An install without it is not current, so the next build adds it.
    monkeypatch.setattr(cbb, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(cbb.CodexBrandedBuilder, "build_key", classmethod(lambda cls: "k"))
    (tmp_path / "build-key").write_text("k\n")
    _bin(tmp_path, CLIENT)
    assert cbb.CodexBrandedBuilder.is_current() is not built
    _bin(tmp_path, [RESCUE])
    assert cbb.CodexBrandedBuilder.is_current() is True


def _package(tmp_path: Path, target: str, names: list[str]) -> subprocess.CompletedProcess:
    folder = _bin(tmp_path, names)
    command = [
        str(ROOT / "scripts" / "package_ragon.sh"),
        target,
        str(folder),
        str(tmp_path / "out"),
    ]
    return subprocess.run(command, capture_output=True, text=True)


@POSIX
@pytest.mark.parametrize(
    "target",
    [
        "aarch64-apple-darwin",
        "x86_64-apple-darwin",
        "aarch64-unknown-linux-gnu",
        "x86_64-unknown-linux-gnu",
    ],
)
def test_a_mac_or_linux_client_is_not_packaged_without_it(tmp_path, target):
    done = _package(tmp_path, target, CLIENT)
    assert done.returncode == 1 and RESCUE in done.stderr
    done = _package(tmp_path, target, [RESCUE])
    assert done.returncode == 0, done.stderr
    archive = f"{RESCUE}-{target}.gz"
    assert gzip.decompress((tmp_path / "out" / archive).read_bytes()) == RESCUE.encode()
    assert archive in (tmp_path / "out" / f"ragon-{target}.sha256sums").read_text()


@pytest.mark.parametrize("missing", WINDOWS_PROGRAMS)
def test_a_windows_client_is_not_packaged_without_it(tmp_path, monkeypatch, missing):
    """Bug #2605: a build without the telemetry exporter was packaged and passed."""
    package = _module(ROOT / ".github" / "scripts" / "package_ragon.py")
    target = "x86_64-pc-windows-msvc"
    others = [name for name in WINDOWS_PROGRAMS if name != missing]
    folder = _bin(tmp_path, CLIENT + others, ".exe")
    monkeypatch.setattr(package, "IS_WINDOWS", True)
    monkeypatch.setattr(package, "EXE_SUFFIX", ".exe")
    builder = package.CodexBrandedBuilder
    monkeypatch.setattr(builder, "host_target", classmethod(lambda cls: target))
    ragon = str(Path(folder) / "ragon.exe")
    monkeypatch.setattr(builder, "executable_path", classmethod(lambda cls: ragon))
    monkeypatch.setattr(sys, "argv", ["package_ragon.py", str(tmp_path / "out")])
    with pytest.raises(SystemExit, match=missing):
        package.main()
    _bin(tmp_path, [missing], ".exe")
    package.main()
    assert f"{missing}-{target}.gz" in (tmp_path / "out" / f"ragon-{target}.sha256sums").read_text()


def test_the_mac_program_is_signed_and_notarised_and_the_release_stops_without_it():
    sign = (ROOT / "scripts" / "macos" / "sign_binaries.sh").read_text()
    signed, required = re.findall(r"^for name in (ragon [^;]*); do", sign, re.M)
    assert RESCUE in signed.split() and RESCUE in required.split()
    clients = (WORKFLOWS / "build-clients.yml").read_text()
    notarised = re.search(r"for name in (ragon [^;]*ragon-fetch[^;]*); do", clients)
    assert RESCUE in notarised.group(1).split()
    # Both real programs start once where they are built, before they are packaged.
    assert re.search(r'"\$RAGON_BIN/ragon-rescue" --status', clients)
    assert re.search(r'"\$bin/ragon-rescue.exe" --status', (WORKFLOWS / "windows.yml").read_text())


def test_the_release_requires_it_for_each_platform():
    release = (WORKFLOWS / "release.yml").read_text()
    for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc"):
        assert f'--require "{RESCUE}-{target}.gz"' in release
    assert f'--require "{RESCUE}-${{machine}}-unknown-linux-gnu.gz"' in release
    build = (WORKFLOWS / "release-build.yml").read_text()
    listed = re.search(r'sha256sum ("ragon-\$target.gz"[^>]*)>', build).group(1)
    assert f'"{RESCUE}-$target.gz"' in listed
    assert f'"$bin/{RESCUE}" > "dist/{RESCUE}-$target.gz"' in build
    assert f'"$bin/{RESCUE}" --status' in build


def test_a_staged_mac_client_has_it_from_the_version_that_brings_it():
    stage = _module(ROOT / "scripts" / "mac_clients_stage.py")
    for version, there in [
        ("0.9.10.1", False),
        ("0.9.11", False),
        ("0.9.12-beta.1", True),
        ("0.10.0", True),
    ]:
        assert (RESCUE in stage.binaries(version)) is there, version


def test_both_installers_take_it_where_a_release_carries_it():
    sh = (ROOT / "install.sh").read_text(encoding="utf-8")
    assert RESCUE in re.search(r'^OPTIONAL="([^"$]*)"$', sh, re.M).group(1).split()
    # It asks for administrator rights at one fixed path, so the copy in the client is not on PATH.
    unlinked = re.search(r'case "\$name" in ([a-z0-9|-]+)\) ;; \*\) link', sh).group(1)
    assert RESCUE in unlinked.split("|")
    ps1 = (ROOT / "install.ps1").read_text(encoding="utf-8")
    assert f'"{RESCUE}"' in re.search(r"\$Optional = @\((.*)\)", ps1).group(1)


STORES = ROOT / "ragon-rs" / "update-rollback" / "src" / "stores.rs"
CODEX = ROOT / "codex" / "codex-rs"


def _known_stores() -> dict[str, int]:
    listed = re.search(r"^const KNOWN: .*?= \[(.*?)^\];", STORES.read_text(), re.M | re.S).group(1)
    return {name: int(newest) for name, newest in re.findall(r'\("([^"]+)", (\d+)\)', listed)}


def test_a_document_index_of_this_version_is_one_that_a_rollback_knows():
    source = (ROOT / "ragon-docs-rs" / "src" / "store.rs").read_text()
    assert re.search(r"^pub const MIGRATIONS: &\[&str\] = &\[\];", source, re.M), (
        "the document index has a new format: raise `documents` in KNOWN, and this test with it"
    )
    assert re.search(r"^pub const SCHEMA_VERSION: i64 = 1 \+ ", source, re.M)
    assert _known_stores()["documents"] == 1


@pytest.mark.skipif(not CODEX.is_dir(), reason="the codex submodule is not checked out")
def test_the_databases_of_codex_are_the_ones_that_a_rollback_knows():
    """A database of a newer format that is not in the list would stop every rollback on a real machine."""
    files = [CODEX / "state" / "src" / "sqlite.rs", CODEX / "ext/agent-message-board/src/local.rs"]
    named = re.compile(r'^(?:pub )?const \w+: &str = "([a-z_0-9]+)_(\d+)\.sqlite";', re.M)
    codex = {
        name: int(newest) for file in files for name, newest in named.findall(file.read_text())
    }
    assert len(codex) >= 7
    known = _known_stores()
    assert {name: known.get(name) for name in codex} == codex


@pytest.mark.parametrize(
    ("system", "installer", "listed"),
    [
        (
            "MAC",
            "install.sh",
            r'(?m)^(?:\[ "\$\(uname -s\)" = Darwin \] && )?OPTIONAL="(?:\$OPTIONAL )?([^"$]+)"',
        ),
        ("WINDOWS", "install.ps1", r"(?m)^\s*\$Optional = @\(([^)]+)\)"),
    ],
)
def test_an_update_brings_every_program_that_the_installer_puts_there(system, installer, listed):
    """A program that only the installer knows stays old in every update, and refuses the set-up."""
    update = (ROOT / "ragon-rs/src/update.rs").read_text(encoding="utf-8")
    ours = re.search(rf"const {system}: \[&str; \d+\] = \[([^\]]+)\]", update).group(1)
    theirs = " ".join(re.findall(listed, (ROOT / installer).read_text(encoding="utf-8")))
    names = r"[a-z][a-z-]+"
    assert sorted(re.findall(names, ours)) == sorted(re.findall(names, theirs))


CRATES = ("ragon-rs/watchdog", "ragon-rs/update-rollback")
# Stands for cargo as far as the step can tell: it refuses a crate below the launcher's manifest, writes
# the lock file and the target folder, and starts the test program through the runner it is given.
CARGO = r"""#!/bin/bash
set -eu
runner=() manifest=
while [ $# -gt 0 ]; do
  case "$1" in
    --manifest-path) manifest="$2"; shift ;;
    --config) [ "$2" = "target.'cfg(unix)'.runner = 'sudo'" ] && runner=(sudo); shift ;;
  esac
  shift
done
crate="$(dirname "$manifest")"
if [ -e "$crate/../Cargo.toml" ]; then echo "error: failed to find a workspace root" >&2; exit 101; fi
target="${CARGO_TARGET_DIR:-$crate/target}"
mkdir -p "$target"
touch "$crate/Cargo.lock"
echo "cargo $(basename "$crate") root=${AS_ROOT:-no}" >> "$CALLS"
printf '#!/bin/bash\necho "%s root=${AS_ROOT:-no}" >> "%s"\n' "$(basename "$crate")" "$CALLS" > "$target/tests"
chmod +x "$target/tests"
${runner[@]+"${runner[@]}"} "$target/tests"
var="RESULT_$(basename "$crate" | tr - _)"
case "${!var:-ok}" in
  ok) echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out"
      echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out" ;;
  none) echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out" ;;
  red) echo "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out"; exit 101 ;;
esac
"""
# Drops what sudo drops, apart from the names it is told to keep.
SUDO = r"""#!/bin/bash
kept=("PATH=$PATH" "CALLS=$CALLS" AS_ROOT=yes)
case "$1" in --preserve-env=*)
  for name in $(echo "${1#*=}" | tr , " "); do [ -z "${!name:-}" ] || kept+=("$name=${!name}"); done
  shift ;;
esac
for name in ${!RESULT_*}; do kept+=("$name=${!name}"); done
exec env -i "${kept[@]}" "$@"
"""


def _access_list_step() -> dict:
    import yaml

    jobs = yaml.safe_load((WORKFLOWS / "build-clients.yml").read_text(encoding="utf-8"))["jobs"]
    steps = [step for job in jobs.values() for step in job["steps"]]
    (found,) = (s for s in steps if "--ignored access_list" in s.get("run", ""))
    return found


def _files(folder: Path) -> dict[str, bytes | None]:
    return {
        str(path.relative_to(folder)): path.read_bytes() if path.is_file() else None
        for path in folder.rglob("*")
    }


def _run_access_list_step(tmp_path: Path, **results: str) -> tuple[int, str, list[str]]:
    """The step's own shell text in a small checkout; what it leaves behind fails here."""
    runner, tools = tmp_path / "runner", tmp_path / "sudo"
    cargo_bin = runner / "home" / ".cargo" / "bin"
    for folder in (cargo_bin, runner / "temp", tools):
        folder.mkdir(parents=True)
    for path, text in ((cargo_bin / "cargo", CARGO), (tools / "sudo", SUDO)):
        path.write_text(text)
        path.chmod(0o755)
    for folder in ("ragon-rs", *CRATES):
        (runner / "checkout" / folder).mkdir(parents=True)
        (runner / "checkout" / folder / "Cargo.toml").write_text(folder)
    before = _files(runner)
    calls = tmp_path / "calls"
    calls.touch()
    env = {
        "PATH": f"{tools}:/usr/bin:/bin",
        "HOME": str(runner / "home"),
        "RUNNER_TEMP": str(runner / "temp"),
        "CALLS": str(calls),
        **{f"RESULT_{crate}": result for crate, result in results.items()},
    }
    done = subprocess.run(
        ["bash", "-e", "-c", _access_list_step()["run"]],
        cwd=runner / "checkout",
        env=env,
        capture_output=True,
        text=True,
    )
    assert _files(runner) == before, done.stdout + done.stderr
    return done.returncode, done.stdout + done.stderr, calls.read_text().splitlines()


def test_the_root_tests_of_the_mac_access_lists_run_in_the_client_build():
    """Bug #2402: the access-list tests need root on a Mac and are `#[ignore]`d, so no one ran them."""
    step = _access_list_step()
    # sudo is passwordless on a GitHub-hosted Mac only.
    assert "macOS" in step["if"] and "github-hosted" in step["if"]
    for crate in CRATES:
        assert f"{crate}/Cargo.toml" in step["run"], crate


@POSIX
def test_the_access_list_step_builds_each_crate_alone_and_only_its_tests_run_as_root(tmp_path):
    """Bug #2603: cargo stopped at the launcher's manifest, and as root it would own what it wrote."""
    code, output, calls = _run_access_list_step(tmp_path)
    assert code == 0, output
    assert calls == [
        "cargo watchdog root=no",
        "watchdog root=yes",
        "cargo update-rollback root=no",
        "update-rollback root=yes",
    ]


@POSIX
@pytest.mark.parametrize("crate", ["watchdog", "update_rollback"])
@pytest.mark.parametrize("result", ["none", "red"])
def test_the_access_list_step_fails_where_a_crate_ran_no_test_or_a_red_one(tmp_path, crate, result):
    """Bug #2604: cargo is content with a name that matches no test."""
    code, output, calls = _run_access_list_step(tmp_path, **{crate: result})
    assert code != 0, output
    # It got as far as that crate's tests, so nothing else stopped it.
    assert calls[-1] == f"{crate.replace('_', '-')} root=yes"
    assert ("no access_list test ran in" in output) is (result == "none")


def test_every_reader_of_a_service_knows_the_guard_that_the_set_up_writes():
    """#3882: whose service it is, is judged without the guard, and only that exact text is one."""
    crate = ROOT / "ragon-rs" / "update-rollback" / "src"
    reader = (ROOT / "ragon-rs/supervisor/src/start_guard.rs").read_text(encoding="utf-8")
    maker = (ROOT / "ragon-rs/supervisor/src/job_service.rs").read_text(encoding="utf-8")
    install = (ROOT / "install.ps1").read_text(encoding="utf-8")
    # Windows: one text before the command line.
    written = (crate / "services.rs").read_text(encoding="utf-8")
    assert r"""format!("\"{}\" --start={name} -- ", self.rescue.display())""" in written
    assert r"""format!("\"{rescue}\" --start={service} -- ")""" in reader
    assert '$Guard = "`"$Rescue`" --start=$Service-$Work -- "' in install
    # The program, at its fixed place.
    places = (crate / "platform.rs").read_text(encoding="utf-8")
    rescue = (crate / "rescue.rs").read_text(encoding="utf-8")
    assert "Ragon-Generations" in places
    assert '.join(format!("ragon-rescue{}", std::env::consts::EXE_SUFFIX))' in places
    assert r'WINDOWS_RESCUE: &str = r"Ragon-Generations\ragon-rescue.exe"' in reader
    assert r'"Ragon-Generations\ragon-rescue.exe"' in install
    assert "/usr/local/lib/ragon-generations" in places
    assert 'MAC_RESCUE: &str = "/usr/local/lib/ragon-generations/ragon-rescue"' in reader
    # The set-up of one service asks for its guard in the words that ragon-rescue reads.
    assert 'const GUARD: &str = "--guard=";' in rescue
    assert 'format!("--guard={service}")' in maker


def test_both_per_user_service_writers_record_the_stable_launcher():
    # #6089: the helper has its own test; this one fails when a writer stops asking it.
    from pathlib import Path

    root = Path(__file__).resolve().parents[1] / "ragon-rs"
    web = (root / "web/src/cli.rs").read_text(encoding="utf-8")
    automations = (root / "automations-cli/src/enable.rs").read_text(encoding="utf-8")
    assert web.count("machine::user_service_launcher(&environment.ragon)") == 2
    assert "machine::user_service_launcher(&current)" in automations
