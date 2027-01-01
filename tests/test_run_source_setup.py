"""Run scripts that copy their sources reach their test with everything it is built from (tracker #7020).

Only the compiler and npm are stand-ins: they check the sources they are given, as the real ones do first.
"""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="the run scripts and the stand-in tools are shell scripts"
)

REPO = Path(__file__).resolve().parents[1]

# The tar of a Mac reads "./NAME" in an exclude as "NAME", at any depth. For GNU tar that is the plain "NAME".
TAR = """#!/bin/bash
args=()
for arg; do args+=("${arg/#--exclude=.\\//--exclude=}"); done
exec %s "${args[@]}"
"""

CARGO = r"""
import re, sys, tomllib
from pathlib import Path

args = sys.argv[1:]
own = args[:args.index("--")] if "--" in args else args
manifest = Path(own[own.index("--manifest-path") + 1] if "--manifest-path" in own else "Cargo.toml").resolve()
seen = set()

def load(path, root=False):
    if path in seen:
        return
    seen.add(path)
    if not path.is_file():
        sys.exit(f"error: manifest path `{path}` does not exist")
    data = tomllib.loads(path.read_text())
    for parent in path.parent.parents:
        above = parent / "Cargo.toml"
        if above.is_file():
            outer = tomllib.loads(above.read_text())
            if "workspace" in outer:
                break
            if any(isinstance(v, dict) and v.get("workspace") for v in outer["package"].values()):
                sys.exit(f"error: failed to find a workspace root for {above}")
    for source in (path.parent / "src").rglob("*.rs"):
        for name in re.findall(r'include_(?:str|bytes)!\(\s*"([^"]+)"', source.read_text()):
            if not (source.parent / name).is_file():
                sys.exit(f"error: couldn't read `{name}` of {source}")
    kinds = ["dependencies", "build-dependencies"] + ["dev-dependencies"] * root
    for table in [data, *data.get("target", {}).values()]:
        for kind in kinds:
            for spec in table.get(kind, {}).values():
                if isinstance(spec, dict) and "path" in spec:
                    load((path.parent / spec["path"] / "Cargo.toml").resolve())

load(manifest, True)
print(f"test {own[-1]} ... ok")
print("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")
"""

NPM = r"""
import os, re, sys
from pathlib import Path

if sys.argv[1] == "test":
    seen, todo = set(), [Path(sys.argv[3]).resolve()]
    while todo:
        source = todo.pop()
        if source in seen:
            continue
        seen.add(source)
        if source.suffix not in (".ts", ".tsx"):
            continue
        # Types are erased: only the modules loaded at run time count.
        imports = r'^(?:import|export) (?!type )(?:[^;"]*? from )?"(\.[^"?]+)'
        for name in re.findall(imports, source.read_text(), re.M):
            base = source.parent / name
            found = [p for p in (base, Path(f"{base}.ts"), Path(f"{base}.tsx"), base / "index.ts") if p.is_file()]
            if not found:
                sys.exit(f"Error: Cannot find module '{name}' imported from {source}")
            todo.append(found[0].resolve())
    Path(os.environ["REACHED"]).touch()
"""


def run(issue, tmp_path):
    tools = tmp_path / "bin"
    tools.mkdir()
    for name, text in (
        ("tar", TAR % shutil.which("tar")),
        ("cargo", f"#!{sys.executable}\n{CARGO}"),
        ("npm", f"#!{sys.executable}\n{NPM}"),
    ):
        (tools / name).write_text(text)
        (tools / name).chmod(0o755)
    head = subprocess.run(
        ["git", "-C", str(REPO), "rev-parse", "HEAD"], capture_output=True, text=True, check=True
    ).stdout.strip()
    environment = {
        "PATH": f"{tools}:{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path),
        "REACHED": str(tmp_path / "reached"),
        "RUN_ISSUE": issue,
        "RUN_PLATFORM": "mac",
        "RUN_HEAD": head,
        "RUN_REPO": str(REPO),
        "RUN_EVIDENCE": str(tmp_path / "evidence"),
        "RUN_PYTHON": sys.executable,
    }
    return subprocess.run(
        ["bash", str(REPO / "runs" / f"{issue}.sh")],
        capture_output=True,
        text=True,
        env=environment,
        timeout=300,
    )


@pytest.mark.xfail(strict=True, reason="bug #7020: the copy lacks sources or stays in a workspace")
@pytest.mark.parametrize("issue", ["5805", "5981", "5982", "5983", "5995", "6278", "6281"])
def test_a_run_script_gives_cargo_a_complete_crate(issue, tmp_path):
    ran = run(issue, tmp_path)
    assert ran.returncode == 0, ran.stdout + ran.stderr
    assert re.search(rf"^RUN-RESULT issue={issue} result=PASS ", ran.stdout, re.M), ran.stdout


@pytest.mark.xfail(strict=True, reason="bug #7020: desktop/shared is not copied")
def test_the_composer_run_gives_vitest_every_module(tmp_path):
    ran = run("5659", tmp_path)
    assert (tmp_path / "reached").exists(), ran.stdout + ran.stderr
