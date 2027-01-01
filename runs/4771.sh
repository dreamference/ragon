#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark scope=platform-specific kit=none tools=cargo,python3.11
# Run script for #4771, its row #32: the live check and the red control that windows.yml runs there with ragon.exe.
# Here the bridge crates are built without the Codex workspace, and `ragon chat` is a program of a few lines.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
export TMPDIR=/tmp
start_run 4771 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source .github ragon-rs contracts dreamference tests
cd "$fixture/source"
# The workflow has the step that runs the proof, and it is not let off.
step=$(sed -n '/- name: Supervised bridges$/,/^      - /p' .github/workflows/windows.yml)
grep -q 'supervised-bridges-proof.py' <<<"$step" || exit 1
if grep -q 'continue-on-error' <<<"$step"; then exit 1; fi

# These leaf crates build outside the Codex workspace.
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache would keep a server in the fixture's temporary folder after this run.
export RUSTC_WRAPPER=
mkdir -p ragon-rs/chat/examples
# What `ragon chat` of the launcher does with the supervisor's folders (ragon-rs/src/chat.rs), without its gate.
cat > ragon-rs/chat/examples/run_4771.rs <<'RS'
#[tokio::main]
async fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    assert_eq!(words.first().map(String::as_str), Some("chat"));
    let folder = |name: &str| std::path::PathBuf::from(std::env::var_os(name).expect(name));
    let node = folder("RAGON_NODE_DIR");
    let environment = ragon_chat::Environment {
        codex_home: folder("CODEX_HOME"),
        home: folder("HOME"),
        ragon: std::env::current_exe().expect("current_exe"),
        accounts: None,
    };
    let dirs = ragon_chat::SupervisedDirs {
        chat_dir: Some(node.join(ragon_chat::sidecar::SIDECAR_ID)),
        state_dir: Some(node.join("node")),
        node_dir: Some(node),
    };
    std::process::exit(ragon_chat::cli::run_cli_with_browse_supervised(&words[1..], environment, dirs, &|_| None).await);
}
RS
{
    cargo build --manifest-path ragon-rs/supervisor/Cargo.toml --bin ragon-supervisor --bin ragon-standin-engine || exit 1
    cargo build --manifest-path ragon-rs/signal/Cargo.toml --bin ragon-signal || exit 1
    cargo build --manifest-path ragon-rs/chat/Cargo.toml --example run_4771
} 2>&1 | tee "$RUN_EVIDENCE/build.log"
"${RUN_PYTHON:-python3}" tests/windows/supervised-bridges-proof.py "$CARGO_TARGET_DIR/debug" \
    "$CARGO_TARGET_DIR/debug/examples/run_4771" "$fixture/proof" 2>&1 | tee "$RUN_EVIDENCE/proof.log"
[[ $(grep -c '^PASS ' "$RUN_EVIDENCE/proof.log") == 2 ]] || exit 1
finish_run
