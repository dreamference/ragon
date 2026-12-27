#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=shared
set -euo pipefail

source "$(dirname "$0")/common.bash"
start_run 4763 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
case $(uname -s) in Linux|Darwin) ;; *) exit 1 ;; esac

# Build from the pinned checkout and use a disposable home for the launcher tests.
python3 - "$fixture" "$RUN_EVIDENCE" <<'PY'
import os
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

fixture, evidence = map(Path, sys.argv[1:])
source = fixture / "src"
if not CodexBrandedBuilder.prepare_source(str(source)):
    sys.exit("Could not prepare the launcher workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(source))
if not v8:
    sys.exit("Could not verify the V8 build input")
home = fixture / "home"
home.mkdir()
env = dict(os.environ, **RELEASE_PROFILE_OVERRIDES)
env.update(v8)
env.update(
    CARGO_HOME=os.environ.get("CARGO_HOME", str(Path.home() / ".cargo")),
    RUSTUP_HOME=os.environ.get("RUSTUP_HOME", str(Path.home() / ".rustup")),
    HOME=str(home),
)
for case in ("restores_the_recorded_copy", "rolls_back_a_failed_publish"):
    name = f"update::tests::interrupted_desktop_swap_{case}"
    with (evidence / f"{case}.log").open("w") as log:
        subprocess.run(
            ["cargo", "test", "--release", "-j2", "-p", "ragon-launcher", "--lib", name, "--", "--exact"],
            cwd=source / "codex-rs", env=env, stdout=log, stderr=subprocess.STDOUT, check=True,
        )
PY
for case in restores_the_recorded_copy rolls_back_a_failed_publish; do
    expect_cargo_pass "$RUN_EVIDENCE/$case.log" "update::tests::interrupted_desktop_swap_$case"
done
finish_run
