#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none tools=cargo
# A session must be found open under a login's runtime folder, which lies below root's /run: a tmpfs
# where the user can make no file to read the time from.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5136 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export CARGO_TARGET_DIR="$fixture/target"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
# A compiler cache server started here would outlive the fixture its TMPDIR names.
export RUSTC_WRAPPER=
copy_source ragon-rs
crate=$fixture/source/ragon-rs/airgapped

# The mounts are said by the test: the same on every machine.
name=tests::a_session_is_open_where_a_tmpfs_above_takes_no_file
log=$RUN_EVIDENCE/test.log
(cd "$crate" && cargo test --lib "$name" -- --exact) > "$log" 2>&1 || {
    tail -30 "$log" >&2
    exit 1
}
expect_cargo_pass "$log" "$name"
(cd "$crate" && cargo test) > "$RUN_EVIDENCE/crate.log" 2>&1 || {
    tail -30 "$RUN_EVIDENCE/crate.log" >&2
    exit 1
}

# The mounts of this machine, where the run has a login's own runtime folder.
runtime=/run/user/$(id -u)
if [[ $(stat -f -c %T /run) == tmpfs && ! -w /run && -w $runtime && $(stat -f -c %T "$runtime") == tmpfs ]]; then
    mkdir -p "$fixture/login/src" "$fixture/home/.config" "$fixture/work"
    printf '[package]\nname = "login"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n[dependencies]\nragon-airgapped = { path = "%s" }\n' \
        "$crate" > "$fixture/login/Cargo.toml"
    cat > "$fixture/login/src/main.rs" <<'RS'
fn main() {
    let work = std::env::current_dir().unwrap();
    let open = ragon_airgapped::Open::now(&["thread-of-no-session"], &[&work]);
    println!("open: {}", open.is_some_and(|open| open.still()));
}
RS
    cargo build --offline --manifest-path "$fixture/login/Cargo.toml" > "$RUN_EVIDENCE/login-build.log" 2>&1 || {
        tail -30 "$RUN_EVIDENCE/login-build.log" >&2
        exit 1
    }
    (cd "$fixture/work" && env -u CODEX_HOME -u DREAMFERENCE_CONFIG_PATH -u DREAMFERENCE_RAGON_AIRGAPPED \
        HOME="$fixture/home" XDG_RUNTIME_DIR="$runtime" "$CARGO_TARGET_DIR/debug/login") > "$RUN_EVIDENCE/login.log"
    cat "$RUN_EVIDENCE/login.log"
    grep -Fxq 'open: true' "$RUN_EVIDENCE/login.log"
else
    echo 'No login runtime folder below a /run of root here: only the test with said mounts ran'
fi
finish_run
