#!/usr/bin/env bash
# est_minutes=4
# Windows sandbox rules and folder sharing (#4919): the decisions of #1256, #2824, #4168, #4117 and
# #3958, on any system. What only Windows can show is in runs/4919.ps1.
# Needs cargo, and Python with this checkout's `dev` extra (.venv, or the python3 in the path).
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
python=python3
[ -x .venv/bin/python ] && python=.venv/bin/python
folder=$(mktemp -d) || exit 1
trap 'rm -rf "$folder"' EXIT

# The crates belong to Codex's workspace in a build. Here they get a small one of their own, with the
# versions of the release, and the launcher's two modules are tested without the rest of it.
crates=$folder/ragon-rs
cp -R ragon-rs "$crates" || exit 1
find "$crates" -name target -type d -prune -exec rm -rf {} +
find "$crates" -mindepth 2 -name Cargo.toml -exec sed -i.bak 's/^\[workspace\]$//' {} +
mkdir -p "$crates/launcher-parts/src" || exit 1
cp -R "$crates/src/long_folder.rs" "$crates/src/sandbox_share.rs" "$crates/src/sandbox_share" "$crates/launcher-parts/src/" || exit 1
cp codex-patches/Cargo.lock "$crates/Cargo.lock" || exit 1
cat > "$crates/Cargo.toml" <<'TOML'
[workspace]
resolver = "2"
members = ["deny-read", "sandbox-network", "launcher-parts"]
TOML
printf '#![allow(dead_code)]\nmod long_folder;\nmod sandbox_share;\n' > "$crates/launcher-parts/src/lib.rs"
cat > "$crates/launcher-parts/Cargo.toml" <<'TOML'
[package]
name = "launcher-parts"
version = "0.0.0"
edition = "2024"
[dependencies]
libc = "0.2"
ragon-node-locator = { path = "../node-locator" }
ragon-safegit = { path = "../safegit" }
ragon-sandbox-network = { path = "../sandbox-network" }
serde_json = "1"
sha2 = "0.10"
tempfile = "3"
[target.'cfg(windows)'.dependencies]
ragon-supervisor = { path = "../supervisor" }
winreg = "0.55"
windows-sys = { version = "0.52", features = [
    "Wdk_Foundation", "Wdk_Storage_FileSystem", "Win32_Foundation", "Win32_Security",
    "Win32_Security_Authorization", "Win32_Storage_FileSystem", "Win32_System_IO",
    "Win32_System_SystemInformation", "Win32_System_Threading",
] }
TOML

(cd "$crates" && cargo test -p ragon-deny-read -p ragon-sandbox-network -p launcher-parts) > "$folder/crates.log" 2>&1 &
crates_pid=$!
"$python" -m pytest -q -p no:cacheprovider --basetemp="$folder/tests" \
    tests/test_night_shift.py::test_the_sandboxed_test_run_names_gits_bash_not_a_bare_bash \
    tests/test_night_shift.py::test_with_only_the_wsl_launcher_a_night_tasks_tests_do_not_start \
    tests/test_codex_branded_builder.py::test_the_patches_stay_small \
    tests/test_codex_branded_builder.py::test_the_windows_sandbox_network_is_asked_about_before_it_changes_and_before_an_airgapped_start \
    tests/test_codex_branded_builder.py::test_the_windows_setup_writes_down_its_passwords_before_the_file_is_there \
    tests/test_codex_branded_builder.py::test_a_sandboxed_command_holds_its_read_denials_from_before_the_setup_to_its_last_process
python_code=$?
wait "$crates_pid"
crates_code=$?
grep -E '^(test |error|warning: unused|test result)|panicked' "$folder/crates.log"
result=FAIL
# A run without the tests of all three is no pass.
if [ "$python_code" = 0 ] && [ "$crates_code" = 0 ] &&
    grep -q '^test a_denial_comes_off_when_the_profile_no_longer_has_it \.\.\. ok$' "$folder/crates.log" &&
    grep -q '^test long_folder::tests::.* \.\.\. ok$' "$folder/crates.log" &&
    grep -q '^test sandbox_share::tests::passwords_changed_after_the_setup_are_not_shared \.\.\. ok$' "$folder/crates.log"; then
    result=PASS
fi
printf 'RUN-RESULT issue=4919 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[ "$result" = PASS ]
