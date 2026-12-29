"""A crate copied out of the checkout takes its path dependencies with it (tracker #4700).

The crates are read from each workflow or script itself, so a new dependency or a changed list is seen here.
"""

import re
import shutil
import subprocess
import sys
import textwrap
import tomllib
from pathlib import Path

import pytest
import yaml

REPO = Path(__file__).resolve().parents[1]
CRATES = REPO / "ragon-rs"

# Stands in for cargo: fails, as cargo does, when a path dependency of the manifest here is missing, or a
# file that a test program here takes in by its path.
FAKE_CARGO = """
import re, sys, tomllib
from pathlib import Path

for test in Path("tests").glob("*.rs"):
    for path in re.findall(r'^#\\[path = "(.+)"\\]', test.read_text(encoding="utf-8"), re.M):
        if not (test.parent / path).is_file():
            sys.exit(f"couldn't find file {path} of {Path.cwd().name}/{test}")
waiting, seen = [Path.cwd()], set()
while waiting:
    folder = waiting.pop()
    manifest = tomllib.loads((folder / "Cargo.toml").read_text(encoding="utf-8"))
    tables = [manifest, *manifest.get("target", {}).values()]
    for table in tables:
        for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, value in table.get(kind, {}).items():
                if isinstance(value, dict) and "path" in value:
                    needed = (folder / value["path"]).resolve()
                    if not (needed / "Cargo.toml").is_file():
                        sys.exit(f"cannot resolve {name} for {folder.name}")
                    if needed not in seen:
                        seen.add(needed)
                        waiting.append(needed)
"""


@pytest.mark.skipif(
    sys.platform == "win32" or not shutil.which("bash"), reason="runs the step under bash"
)
def test_the_windows_standalone_crate_step_stages_what_each_crate_needs(tmp_path: Path) -> None:
    """The step's own script, with an empty RUNNER_TEMP, finds every path dependency when it builds."""
    workflow = yaml.safe_load(
        (REPO / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    step = next(
        s
        for s in workflow["jobs"]["tools"]["steps"]
        if s.get("name") == "Test the launcher's standalone crates"
    )
    bin_dir, runner_temp = tmp_path / "bin", tmp_path / "runner"
    bin_dir.mkdir()
    runner_temp.mkdir()
    cargo = bin_dir / "cargo"
    cargo.write_text(f"#!{sys.executable}\n{textwrap.dedent(FAKE_CARGO)}", encoding="utf-8")
    cargo.chmod(0o755)
    done = subprocess.run(
        ["bash", "-c", step["run"]],
        cwd=REPO,
        env={"PATH": f"{bin_dir}:/usr/bin:/bin", "RUNNER_TEMP": str(runner_temp)},
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert done.returncode == 0, done.stderr


def needs(crate: str) -> set[str]:
    """The folders of ``ragon-rs`` that building ``crate`` alone reads: path dependencies and included files."""
    found: set[str] = set()
    waiting = [crate]
    while waiting:
        folder = CRATES / waiting.pop()
        if not (folder / "Cargo.toml").is_file():
            continue
        manifest = tomllib.loads((folder / "Cargo.toml").read_text(encoding="utf-8"))
        paths = [
            value["path"]
            for table in (manifest, *manifest.get("target", {}).values())
            for kind in ("dependencies", "dev-dependencies", "build-dependencies")
            for value in table.get(kind, {}).values()
            if isinstance(value, dict) and "path" in value
        ]
        for source in folder.glob("src/**/*.rs"):
            paths += re.findall(
                r'include_str!\("\.\./(\.\./vectors)/', source.read_text(encoding="utf-8")
            )
        for path in paths:
            target = (folder / path).resolve()
            if (
                target.is_relative_to(CRATES)
                and (name := target.relative_to(CRATES).parts[0]) not in found
            ):
                found.add(name)
                waiting.append(name)
    return found


@pytest.mark.parametrize(
    ("source", "copy", "name"),
    [
        (".github/workflows/build-clients.yml", r"^ *cp -R (ragon-rs/.*)$", r"ragon-rs/([\w-]+)"),
        (".github/workflows/unrun-tests.yml", r"^ *cp -R (ragon-rs/.*)$", r"ragon-rs/([\w-]+)"),
        (".github/workflows/windows.yml", r"^ *cp -r (ragon-rs/log .*)$", r"ragon-rs/([\w-]+)"),
        (
            "tests/windows/night-service-proof.ps1",
            r"foreach \(\$Crate in @\((.*)\)\)",
            r'"([\w-]+)"',
        ),
        ("scripts/advise_p1_gate.sh", r'^.*(cp -R "\$SRC/ragon-rs/.*)$', r"ragon-rs/([\w-]+)"),
    ],
)
def test_every_other_copy_of_crates_takes_their_dependencies(
    source: str, copy: str, name: str
) -> None:
    """Each command that copies crates out to build them names everything they read."""
    lines = re.findall(copy, (REPO / source).read_text(encoding="utf-8"), re.M)
    assert lines, f"{source}: the copy command moved"
    for line in lines:
        staged = set(re.findall(name, line.split("&& rm")[0]))
        missing = {need for crate in staged for need in needs(crate)} - staged
        assert not missing, f"{source}: copies {sorted(staged)} without {sorted(missing)}"


@pytest.mark.skipif(
    sys.platform == "win32" or not shutil.which("bash"), reason="runs the line under bash"
)
def test_the_advise_gate_clears_only_the_build_folders_it_staged(tmp_path: Path) -> None:
    """A reused --work folder keeps the target folders this run did not copy in."""
    script = (REPO / "scripts" / "advise_p1_gate.sh").read_text(encoding="utf-8")
    line = re.search(r'^mkdir -p "\$WORK/ws" && cp -R .*$', script, re.M)
    assert line, "the staging line moved"
    staged = re.findall(r"\$SRC/ragon-rs/([\w-]+)", line.group())
    src, work = tmp_path / "src", tmp_path / "work"
    for crate in staged:
        (src / "ragon-rs" / crate / "target").mkdir(parents=True)
    mine = work / "ws" / "unrelated" / "target"
    mine.mkdir(parents=True)
    (mine / "marker").write_text("the caller's", encoding="utf-8")
    subprocess.run(
        ["bash", "-c", line.group()],
        env={"PATH": "/usr/bin:/bin", "SRC": str(src), "WORK": str(work)},
        check=True,
        timeout=60,
    )
    assert (mine / "marker").is_file(), "removed a target folder this run did not stage"
    left = [crate for crate in staged if (work / "ws" / crate / "target").exists()]
    assert not left, f"copied build folders left in: {left}"
