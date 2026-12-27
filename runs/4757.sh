#!/usr/bin/env bash
# est_minutes=5 needs=none platform=mac scope=platform-specific kit=none
# covers: Mac node same-version update swap failure before the engine moves preserves the live engine and restarts the daemon (#4757).
set -u

run_done=0
fixture=""

end_run() {
    rc=$1
    result=FAIL
    trap - EXIT
    if [ -n "$fixture" ] && [ -d "$fixture" ]; then
        rm -rf -- "$fixture" || rc=1
    fi
    if [ "$rc" = "0" ] && [ "$run_done" = "1" ]; then
        result=PASS
    else
        rc=1
    fi
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' \
        "${RUN_ISSUE:-4757}" "$result" "${RUN_PLATFORM:-unknown}" "${RUN_HEAD:-unknown}"
    exit "$rc"
}

trap 'end_run "$?"' EXIT
trap 'exit 1' TERM HUP INT

if [ -z "${RUN_REPO:-}" ] || [ -z "${RUN_PLATFORM:-}" ] || [ -z "${RUN_EVIDENCE:-}" ] || \
   [ "${RUN_ISSUE:-}" != "4757" ]; then
    printf '%s\n' "Invalid run environment" >&2
    exit 1
fi
case "${RUN_HEAD:-}" in
    [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) ;;
    *) printf '%s\n' "Invalid RUN_HEAD" >&2; exit 1 ;;
esac
if [ "$(uname -s)" != "Darwin" ] && [ "${RUN_ALLOW_NON_MAC:-0}" != "1" ]; then
    printf '%s\n' "runs/4757.sh requires macOS (Darwin)" >&2
    exit 1
fi

mkdir -p "$RUN_EVIDENCE" || exit 1
RUN_EVIDENCE="$(cd "$RUN_EVIDENCE" && pwd -P)" || exit 1
fixture="$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-4757.XXXXXX")" || exit 1
fixture="$(cd "$fixture" && pwd -P)" || exit 1

mkdir -p "$fixture/home" "$fixture/tmp" "$fixture/harness/src" "$fixture/harness/tests/support" || exit 1
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export PATH="$CARGO_HOME/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export CI=1 GIT_TERMINAL_PROMPT=0
export CARGO_TARGET_DIR="$fixture/target"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export TMPDIR="$fixture/tmp"

cp -R "$RUN_REPO/ragon-rs/safegit" "$fixture/safegit" || exit 1
cp -R "$RUN_REPO/ragon-rs/test-home-macros" "$fixture/test-home-macros" || exit 1
cp "$RUN_REPO/ragon-rs/src/mac_node_update.rs" "$fixture/harness/src/mac_node_update.rs" || exit 1
cp "$RUN_REPO/ragon-rs/src/install_record.rs" "$fixture/harness/src/install_record.rs" || exit 1
cp "$RUN_REPO/ragon-rs/tests/mac_node_update_daemon.rs" "$fixture/harness/tests/mac_node_update_daemon.rs" || exit 1
cp "$RUN_REPO/ragon-rs/tests/support/own_main.rs" "$fixture/harness/tests/support/own_main.rs" || exit 1
chmod -R u+w "$fixture" || exit 1

cat > "$fixture/harness/Cargo.toml" <<'TOML' || exit 1
[workspace]

[package]
name = "ragon-launcher"
version = "0.9.12"
edition = "2024"
publish = false

[lib]
name = "ragon_launcher"
path = "src/lib.rs"

[[test]]
name = "mac_node_update_daemon"
harness = false

[dependencies]
anyhow = "1"
futures = { version = "0.3", features = ["std"] }
ragon-safegit = { path = "../safegit" }
serde_json = "1"
sha2 = "0.10"
tempfile = "3"

[dev-dependencies]
ragon-test-home-macros = { path = "../test-home-macros" }
TOML

cat > "$fixture/harness/src/lib.rs" <<'RS' || exit 1
pub mod install_record;
pub mod mac_node_update;

pub mod mac_engine {
    pub const ENGINE_BIN: &str = "bin/ragon-serve";
}

pub mod update {
    use std::collections::HashMap;
    use sha2::{Digest, Sha256};

    pub const EXPORT_COMMAND: &str = "ragon-telemetry-export";

    pub fn parse_sums(text: &str) -> HashMap<String, String> {
        text.lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let digest = parts.next()?.to_lowercase();
                let name = parts.next()?.trim_start_matches('*').to_string();
                Some((name, digest))
            })
            .collect()
    }

    pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

pub mod node_update {
    use anyhow::Context;

    pub fn wait_seconds() -> u64 {
        std::env::var("RAGON_NODE_UPDATE_WAIT_S")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|&s| s > 0)
            .unwrap_or(600)
    }

    pub fn count_in_flight(listing: &str) -> anyhow::Result<usize> {
        let value: serde_json::Value =
            serde_json::from_str(listing.trim()).context("the job list is not JSON")?;
        let records = value.as_array().context("the job list is not an array")?;
        Ok(records
            .iter()
            .filter(|record| matches!(record["status"].as_str(), Some("running" | "queued")))
            .count())
    }

    pub fn entries_safe(listing: &str) -> bool {
        listing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .all(|entry| {
                let entry = entry.replace('\\', "/");
                !entry.starts_with('/')
                    && !entry.contains(':')
                    && !entry.split('/').any(|part| part == "..")
            })
    }
}
RS

cd "$fixture/harness" || exit 1

HOME="$fixture/home" cargo test --release -j 2 --lib mac_node_update::tests:: \
    > "$RUN_EVIDENCE/unit.log" 2>&1 || {
    cat "$RUN_EVIDENCE/unit.log" >&2
    exit 1
}
grep -Fxq "test mac_node_update::tests::a_failed_same_version_swap_before_the_engine_moves_keeps_the_live_engine ... ok" \
    "$RUN_EVIDENCE/unit.log" || exit 1
grep -Eq '^test result: ok\. 24 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' \
    "$RUN_EVIDENCE/unit.log" || exit 1

HOME="$fixture/home" cargo test --release -j 2 --test mac_node_update_daemon \
    > "$RUN_EVIDENCE/daemon.log" 2>&1 || {
    cat "$RUN_EVIDENCE/daemon.log" >&2
    exit 1
}
for expected_daemon_test in \
    "a healthy update leaves the new daemon running" \
    "a new daemon that is not healthy is replaced by the old one" \
    "a new daemon that does not stay up is replaced by the old one" \
    "a failed same-version swap before the engine moves restarts the live daemon" \
    "every test is listed for cargo-nextest" \
    "unknown_filter_runs_nothing_and_succeeds"; do
    grep -Fxq "test $expected_daemon_test ... ok" "$RUN_EVIDENCE/daemon.log" || exit 1
done
[ "$(grep -c '^test .* \.\.\. ok$' "$RUN_EVIDENCE/daemon.log")" = "6" ] || exit 1

awk '
    /if moved\.new_engine \{/ { sub(/if moved\.new_engine \{/, "if true {"); n++ }
    { print }
    END { if (n != 1) exit 1 }
' "$fixture/harness/src/mac_node_update.rs" > "$fixture/harness/src/mac_node_update.rs.red" || exit 1
mv "$fixture/harness/src/mac_node_update.rs.red" "$fixture/harness/src/mac_node_update.rs" || exit 1

if HOME="$fixture/home" cargo test --release -j 2 --lib \
    mac_node_update::tests::a_failed_same_version_swap_before_the_engine_moves_keeps_the_live_engine \
    -- --exact > "$RUN_EVIDENCE/red-control.log" 2>&1; then
    printf '%s\n' "Red control unexpectedly passed after removing moved.new_engine guard" >&2
    exit 1
fi
grep -Fxq "test mac_node_update::tests::a_failed_same_version_swap_before_the_engine_moves_keeps_the_live_engine ... FAILED" \
    "$RUN_EVIDENCE/red-control.log" || exit 1

run_done=1
