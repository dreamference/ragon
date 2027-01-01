#!/usr/bin/env bash
# est_minutes=150 needs=none platform=mac scope=platform-specific kit=none tools=cargo
# covers: 20 unfiltered browser crate passes on macOS 12.3 arm64 with real Chromium and concurrent product tests. Keeps the first recurring DevTools startup failure.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
export TMPDIR="$PWD"
umask 077
start_run 2574 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

if [[ $RUN_PLATFORM != mac || $(uname -s) != Darwin || $(uname -m) != arm64 ]]; then
    printf '%s\n' 'The soak requires macOS 12.x on arm64.' >&2
    exit 1
fi
macos_version=$(sw_vers -productVersion) || exit 1
if [[ $macos_version != 12.* ]]; then
    printf 'The soak requires macOS 12.x; this Mac runs %s.\n' "$macos_version" >&2
    exit 1
fi

for tool in cargo curl ditto git ps rustup shasum tar; do
    command -v "$tool" >/dev/null || { printf 'Required tool is missing: %s\n' "$tool" >&2; exit 1; }
done

python_asset=cpython-3.12.12%2B20251120-aarch64-apple-darwin-install_only_stripped.tar.gz
python_sha=9955ac87eff0d561e64920dc46fd8625912d2c2be4a53c66ad80125d6d9fbdb7
python_archive="$fixture/python.tar.gz"
curl --fail --silent --show-error --location --max-time 120 \
    "https://github.com/astral-sh/python-build-standalone/releases/download/20251120/$python_asset" \
    -o "$python_archive" || exit 1
printf '%s  %s\n' "$python_sha" "$python_archive" | shasum -a 256 -c > "$RUN_EVIDENCE/python.sha256" || exit 1
tar -xzf "$python_archive" -C "$fixture" || exit 1
python="$fixture/python/bin/python3"
"$python" -I -c 'import sys, tomllib; print(sys.version)' > "$RUN_EVIDENCE/python.log" 2>&1 || exit 1

diagnostics="$HOME/Library/Logs/DiagnosticReports"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-$(rustup show active-toolchain | cut -d' ' -f1)}"
[[ -n $RUSTUP_TOOLCHAIN ]] || exit 1
signal_browsers() {
    local signal=$1 record pid started current command
    for record in "$fixture"/browser-pids/*; do
        [[ -f $record ]] || continue
        pid=${record##*/}
        [[ $pid =~ ^[1-9][0-9]*$ ]] || continue
        IFS= read -r started < "$record" || continue
        command=$(ps -ww -p "$pid" -o command= 2>/dev/null) || continue
        [[ $command == "$browser" || $command == "$browser "* ]] || continue
        current=$(LC_ALL=C TZ=UTC ps -p "$pid" -o lstart= 2>/dev/null) || continue
        [[ -n $current && $current == "$started" ]] || continue
        printf 'Sending %s to Chromium PID %s\n' "$signal" "$pid" >&2
        kill "-$signal" "$pid" 2>/dev/null && browser_signalled=1
    done
    return 0
}

cleanup_run() {
    local rc=0
    if [[ -d $fixture/browser-pids ]]; then
        local browser_signalled=0
        signal_browsers TERM
        if [[ $browser_signalled == 1 ]]; then
            sleep 1
            signal_browsers KILL
        fi
    fi
    if [[ -n ${companion_pids:-} ]]; then
        touch "$fixture/stop-companion" || return 1
        local pid
        for pid in "${companion_pids[@]}"; do
            wait "$pid" || rc=1
        done
    fi
    if [[ -n ${test_tmp:-} ]]; then
        rm -rf -- "$test_tmp" || rc=1
    fi
    return "$rc"
}

# Unix sockets in these tests have a 104-byte path limit on macOS.
test_tmp=$(mktemp -d "$PWD/t.XXXXXX") || exit 1
mkdir "$fixture/home" || exit 1
export HOME="$fixture/home" TMPDIR="$test_tmp" CARGO_HOME="$fixture/cargo"
export XDG_CACHE_HOME="$HOME/.cache" XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=none
export TZ=UTC MACOSX_DEPLOYMENT_TARGET=12.3 RAGON_REQUIRE_CHROME=1
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
unset DISPLAY WAYLAND_DISPLAY

chrome_version=150.0.7871.125
chrome_sha=45f92ad28ccc648dac6589405d2bb9d2f5a22bc0054f82693a58dd1694f1721a
chrome_zip="$fixture/chrome.zip"
chrome_url="https://storage.googleapis.com/chrome-for-testing-public/$chrome_version/mac-arm64/chrome-mac-arm64.zip"
source "$RUN_REPO/runs/2574-chromium.bash" || exit 1
download_chromium "$chrome_url" "$chrome_zip" 600 || exit 1
printf '%s  %s\n' "$chrome_sha" "$chrome_zip" | shasum -a 256 -c > "$RUN_EVIDENCE/chromium.sha256" || exit 1
ditto -x -k "$chrome_zip" "$fixture" || exit 1
browser="$fixture/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
[[ -x $browser ]] || exit 1
mkdir "$fixture/browser-pids" || exit 1
# Chromium starts a new session. Record each launcher PID before exec preserves it.
cat > "$fixture/record-browser" <<'BASH' || exit 1
#!/bin/bash
fixture=${0%/*}
started=$(LC_ALL=C TZ=UTC ps -p "$$" -o lstart=) || exit 1
[[ -n $started ]] || exit 1
printf '%s\n' "$started" > "$fixture/browser-pids/$$" || exit 1
exec "$fixture/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing" "$@"
BASH
chmod +x "$fixture/record-browser" || exit 1
export RAGON_BROWSER_EXECUTABLE="$fixture/record-browser"

{
    printf 'head=%s\n' "$RUN_HEAD"
    sw_vers && uname -m && "$python" --version && cargo --version && "$browser" --version
} > "$RUN_EVIDENCE/fixture.log" 2>&1 || exit 1

copy_source .gitmodules dreamference ragon-rs ragon-code-rs codex-patches contracts || exit 1
cd "$fixture/source" || exit 1
"$python" - "$fixture/export" > "$RUN_EVIDENCE/export.log" 2>&1 <<'PY' || exit 1
import importlib.util
import subprocess
import sys
from pathlib import Path

# Reuse the release exporter without importing unrelated runner dependencies.
path = Path("dreamference/runner/codex_branded_builder.py").resolve()
spec = importlib.util.spec_from_file_location("builder", path)
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)
pin = builder.CODEX_LOCKFILE_COMMIT
upstream = Path(sys.argv[1]).with_name("upstream")
subprocess.run(["git", "init", "-q", upstream], check=True)
url = subprocess.check_output(
    ["git", "config", "-f", ".gitmodules", "--get", "submodule.codex.url"], text=True
).strip()
subprocess.run(
    ["git", "-C", upstream, "-c", "fetch.fsckObjects=true", "fetch", "--depth=1", url, pin],
    check=True,
)
fetched = subprocess.check_output(["git", "-C", upstream, "rev-parse", "FETCH_HEAD"], text=True)
if fetched.strip() != pin:
    sys.exit("Fetched source does not match the release pin")
subprocess.run(["git", "-C", upstream, "checkout", "-q", "--detach", pin], check=True)
builder.CODEX_SUBMODULE_DIR = str(upstream)
if not builder.CodexBrandedBuilder.prepare_source(sys.argv[1]):
    sys.exit("Could not prepare the release Rust export")
PY

browser_test=(cargo test --color never --release -j 2 --no-fail-fast)
export CARGO_PROFILE_RELEASE_STRIP=debuginfo
# One loop rebuilds mostly on one core and held a load of only 2.4 to 3.7 with the browser tests (#2574),
# below the floor of 4 (half of 8 cores). So several loops run, each with its own target directory:
# loops that share one would only queue on Cargo's build lock.
companion_loops=(1 2 3 4)
companion=(cargo test --color never --release --locked -j 4 --lib
    --manifest-path "$fixture/source/ragon-code-rs/Cargo.toml")
cd "$fixture/export/codex-rs/ragon/browser" || exit 1
# Resolve the seeded release lock as the release build does, then keep it fixed for the soak.
"${browser_test[@]}" --no-run > "$RUN_EVIDENCE/build.log" 2>&1 || exit 1
browser_test+=(--locked)
"${browser_test[@]}" -- --list > "$RUN_EVIDENCE/browser.list" 2>> "$RUN_EVIDENCE/build.log" || exit 1
"${browser_test[@]}" -- --ignored --list > "$RUN_EVIDENCE/browser-ignored.list" 2>> "$RUN_EVIDENCE/build.log" || exit 1
for loop in "${companion_loops[@]}"; do
    export CARGO_TARGET_DIR="$fixture/companion-target-$loop"
    "${companion[@]}" -- --list > "$RUN_EVIDENCE/companion.list" 2>> "$RUN_EVIDENCE/companion-build.log" || exit 1
    "${companion[@]}" -- --ignored --list > "$RUN_EVIDENCE/companion-ignored.list" 2>> "$RUN_EVIDENCE/companion-build.log" || exit 1
done
export CARGO_TARGET_DIR="$fixture/target"

check_counts() {
    "$python" - "$RUN_EVIDENCE/$1.list" "$RUN_EVIDENCE/$1-ignored.list" "$2" "${3:-}" <<'PY'
import re
import sys
from pathlib import Path

def read(path):
    return Path(path).read_text(encoding="utf-8", errors="replace")

def counts(path):
    return [int(n) for n in re.findall(r"^(\d+) tests?, \d+ benchmarks?$", read(path), re.M)]

total, ignored = map(counts, sys.argv[1:3])
log = read(sys.argv[3])
actual = [tuple(map(int, match)) for match in re.findall(
    r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; 0 filtered out\b",
    log, re.M
)]
expected = [(n - skip, skip) for n, skip in zip(total, ignored)]
required = sys.argv[4]
if not total or len(total) != len(ignored) or actual != expected or not sum(n for n, _ in actual):
    sys.exit(f"Expected nonzero passes with counts {expected}, got {actual}")
if required and log.splitlines().count(f"test {required} ... ok") != 1:
    sys.exit(f"Expected one pass of {required}")
print(f"{sum(n for n, _ in actual)} passed, {sum(n for _, n in actual)} ignored by the crate")
PY
}


companion_loop() {
    local loop=$1 stamp result log="$RUN_EVIDENCE/companion-$1-last.log"
    export CARGO_TARGET_DIR="$fixture/companion-target-$loop"
    while [[ ! -e $fixture/stop-companion ]]; do
        # Rebuild the product crate each time to sustain companion load. Its dependencies stay built.
        touch "$fixture/source/ragon-code-rs/src/lib.rs" || return 1
        stamp=$(date -u +%FT%TZ) || return 1
        RUST_TEST_THREADS=4 "${companion[@]}" > "$log" 2>&1 || return 1
        result=$(check_counts companion "$log") || return 1
        printf '%s\t%s\t%s\n' "$stamp" "$(date -u +%FT%TZ)" "$result" >> "$RUN_EVIDENCE/companion-$loop.tsv" || return 1
    done
}

companion_pids=()
for loop in "${companion_loops[@]}"; do
    companion_loop "$loop" &
    companion_pids+=("$!")
done

load_sample() {
    local pid
    for pid in "${companion_pids[@]}"; do
        kill -0 "$pid" 2>/dev/null || return 1
    done
    sysctl -n vm.loadavg | awk '$2 ~ /^[0-9]+([.][0-9]+)?$/ { print $2; ok=1 } END { exit !ok }'
}

# Passes finished by each loop, comma-separated.
companion_count() {
    local loop file n all=
    for loop in "${companion_loops[@]}"; do
        file="$RUN_EVIDENCE/companion-$loop.tsv"
        n=0
        if [[ -s $file ]]; then
            n=$(($(wc -l < "$file")))
        fi
        all=$all${all:+,}$n
    done
    printf '%s\n' "$all"
}


printf 'attempt\tUTC\texit\tload_before\tload_after\tcompanion_before\tcompanion_after\tcounted\n' > "$RUN_EVIDENCE/soak.tsv" || exit 1
count=0
for ((attempt=1; attempt<=30 && count<20; attempt++)); do
    before=$(load_sample) || exit 1
    started=$(companion_count) || exit 1
    stamp=$(date -u +%FT%TZ) || exit 1
    log="$RUN_EVIDENCE/attempt-$attempt.log"
    status=0
    "${browser_test[@]}" > "$log" 2>&1 || status=$?
    after=$(load_sample) || exit 1
    completed=$(companion_count) || exit 1
    if grep -Fq 'Clean Chromium failed to start its DevTools pipe' "$log"; then
        printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\tstartup-failure\n' \
            "$attempt" "$stamp" "$status" "$before" "$after" "$started" "$completed" >> "$RUN_EVIDENCE/soak.tsv" || exit 1
        "$python" - "$diagnostics" "$fixture" "$RUN_EVIDENCE" <<'PYTHON' || exit 1
from pathlib import Path
from shutil import copyfile
import sys

diagnostics, fixture, evidence = map(Path, sys.argv[1:])
# Copy reports only for this run's private browser, whose executable path is in the report.
for report in diagnostics.glob("Google Chrome for Testing*"):
    if not report.is_file() or report.suffix not in {".ips", ".crash"}:
        continue
    with report.open(encoding="utf-8", errors="replace") as stream:
        if str(fixture) in stream.read(65536):
            copyfile(report, evidence / report.name)
PYTHON
        printf 'DevTools startup failure in %s\n' "$log" >&2
        exit 1
    fi
    counted=no
    if [[ $status == 0 ]] &&
        check_counts browser "$log" the_air_gap_ends_a_real_chromium_that_no_call_is_using >> "$RUN_EVIDENCE/counts.log" 2>&1 &&
        awk -v before="$before" -v after="$after" -v started="$started" -v completed="$completed" \
            'BEGIN {
                n = split(started, was, ","); split(completed, now, ",")
                for (i = 1; i <= n; i++) if (now[i] + 0 <= was[i] + 0) exit 1
                exit !(n && before >= 4 && after >= 4)
            }'; then
        count=$((count + 1))
        counted=yes
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$attempt" "$stamp" "$status" "$before" "$after" "$started" "$completed" "$counted" >> "$RUN_EVIDENCE/soak.tsv" || exit 1
done
[[ $count == 20 ]] || exit 1
finish_run
