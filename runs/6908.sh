#!/usr/bin/env bash
# Tracker #6908, Linux only: the adopted-generation desktop handover, what an update does when it cannot tell whether
# the app is open, and with two packaged apps of this commit the handover at the real paths and `ragon update` from one
# to the next. It proves nothing about a shipped earlier installer or about Mac and Windows, so it gives no result there.
# est_minutes=75 needs=none platform=linux scope=shared kit=none tools=git,node,npm,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6908 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $RUN_PLATFORM == linux ]] || block_run 'the packaged upgrade is proven on Linux only'
src="$fixture/src"
mkdir -p "$src"
git -C "$RUN_REPO" archive "$RUN_HEAD" desktop ragon-rs/update-rollback \
    ragon-rs/watchdog/src/mac_acl.rs | tar -xf - -C "$src"
cargo build --locked -j "${CARGO_BUILD_JOBS:-4}" \
    --manifest-path "$src/ragon-rs/update-rollback/Cargo.toml" --target-dir "$fixture/target" --example rescue_fixture
export RAGON_DESKTOP_RESCUE_BIN="$fixture/target/debug/examples/rescue_fixture"
export RAGON_DESKTOP_RESCUE_REQUIRED=1
cd "$src/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund
npx --no-install vitest run --maxWorkers=4 --reporter=default --reporter=json \
    --outputFile.json="$RUN_EVIDENCE/desktop-rescue-6908.json" \
    src/installed-version.test.ts -t 'starts the adopted desktop generation'
expect_vitest_passes "$RUN_EVIDENCE/desktop-rescue-6908.json" 1 'starts the adopted desktop generation'

for tool in python3 bwrap dpkg-deb ssh-keygen ssh curl; do
    command -v "$tool" > /dev/null || block_run "no $tool"
done
private=(bwrap --dev-bind / / --unshare-pid --unshare-net --proc /proc)
"${private[@]}" true || block_run 'no unprivileged namespaces'

cd "$fixture"
cargo build --locked -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$src/ragon-rs/update-rollback/Cargo.toml" \
    --target-dir "$fixture/target" --bin ragon-rescue
rm -rf -- "$src"
# A launcher takes a release from this machine only with the test feature `standin-release`; no release has it.
export_codex
prepare_run_python
new=$(PYTHONPATH="$fixture/source" python3 -c 'import dreamference; print(dreamference.__version__)')
old=0.8.9
cd "$fixture/src/codex-rs"
for probe in update::e2e::an_update_tells_a_failed_look_for_the_app_from_an_open_app \
    update::tests::a_pgrep_that_gives_no_answer_is_a_failed_look \
    update::tests::a_tasklist_that_gives_no_answer_is_a_failed_look \
    update::tests::a_late_open_desktop_defers_windows_setup \
    update::tests::a_late_look_for_the_app_says_what_it_found; do
    log="$RUN_EVIDENCE/${probe##*::}.log"
    cargo test --release -p ragon-launcher --lib -- --exact "$probe" > "$log" 2>&1 || { tail -n 40 "$log"; exit 1; }
    expect_cargo_pass "$log" "$probe"
done
# The real `ragon update` against a signed release of this machine, without an answer from `pgrep`.
probe=an_app_that_could_not_be_looked_for_is_kept_and_named
log="$RUN_EVIDENCE/$probe.log"
RAGON_VERSION=0.9.1 cargo test --release -p ragon-launcher --features standin-release --test update_standin_release \
    -- "$probe" > "$log" 2>&1 || { tail -n 40 "$log"; exit 1; }
expect_cargo_pass "$log" "$probe"
cd "$fixture/source"
run_pytest 1 tests/test_admin_update_real_binary.py::test_a_warning_of_a_successful_update_is_answered_and_kept
cd "$fixture/src/codex-rs"
resources="$fixture/source/desktop/electron/resources"
built="${CARGO_TARGET_DIR:-target}/release"  # A build host names a target folder of its own.
mkdir -p "$resources" "$fixture/kit"
cargo build --release -p codex-code-mode-host --bin codex-code-mode-host > "$RUN_EVIDENCE/helper.log" 2>&1
cp "$built/codex-code-mode-host" "$resources/"
for version in "$old" "$new"; do
    RAGON_VERSION=$version cargo build --release -p codex-cli --bin codex --features ragon-launcher/standin-release \
        > "$RUN_EVIDENCE/launcher-$version.log" 2>&1
    cp "$built/codex" "$fixture/kit/ragon-$version"
done

cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/ui-deps.log" 2>&1
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/electron-deps.log" 2>&1
node scripts/setup-electron.cjs
for version in "$old" "$new"; do
    cp "$fixture/kit/ragon-$version" "$resources/ragon"
    RAGON_VERSION=$version npm run package > "$RUN_EVIDENCE/package-$version.log" 2>&1
    name=new
    [[ $version == "$old" ]] && name=old
    mv out/Ragon-linux-* "$fixture/kit/$name"
done

# A screen of its own, and no Chromium sandbox inside another namespace.
prepare_linux_desktop_runtime "$fixture/kit/new/Ragon"
export RAGON_E2E_APP_ARGS=--no-sandbox
playwright=(env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS xvfb-run -a npx --no-install playwright test -c e2e/playwright.config.ts --workers=1 --retries=0 --reporter=list)

# The set-up's own paths belong to root, so the handover gets a file tree where this user is root and that
# holds them: nothing is written to /usr or /var of the machine.
rescue="$fixture/rescue"
(umask 022; mkdir "$rescue"; RAGON_DESKTOP_RESCUE_FIXTURE="$rescue" "$RAGON_DESKTOP_RESCUE_BIN" --prepare-desktop) \
    > "$fixture/rescue.json"
generation=$(python3 -c 'import json, os, sys; print(os.path.relpath(os.path.dirname(json.load(sys.stdin)[1]), sys.argv[1]))' \
    "$rescue/generations" < "$fixture/rescue.json")
rm -rf -- "$rescue/old app" "$rescue/generations/$generation"
cp -a "$fixture/kit/old" "$rescue/old app"
cp -a "$fixture/kit/new" "$rescue/generations/$generation"
cp "$fixture/target/debug/ragon-rescue" "$rescue/generations/"
chmod -R go-w "$rescue"
tree=(bwrap --unshare-user --uid 0 --gid 0 --unshare-pid --unshare-net --tmpfs /)
for entry in /* /usr/* /usr/local/* /usr/local/lib/*; do
    case "$entry" in
        /usr|/usr/local|/usr/local/lib) tree+=(--dir "$entry") ;;
        /proc|/dev|/tmp|/var|/usr/local/lib/ragon-generations|*'*') ;;
        *) if [[ -L $entry ]]; then tree+=(--symlink "$(readlink "$entry")" "$entry"); else tree+=(--ro-bind "$entry" "$entry"); fi ;;
    esac
done
tree+=(--proc /proc --dev-bind /dev /dev --tmpfs /tmp --dir /var --dir /var/lib --tmpfs /var/tmp --bind "$fixture" "$fixture"
    --bind "$RUN_EVIDENCE" "$RUN_EVIDENCE" --bind "$rescue/state" /var/lib/ragon-update
    --bind "$rescue/generations" /usr/local/lib/ragon-generations --chdir "$PWD")
RAGON_PACKAGED_START_APP="$rescue/old app/Ragon" \
    RAGON_PACKAGED_START_ACTIVE="/usr/local/lib/ragon-generations/$generation/Ragon" \
    "${tree[@]}" "${playwright[@]}" --output="$RUN_EVIDENCE/packaged-start" packaged-start 2>&1 |
    tee "$RUN_EVIDENCE/packaged-start.log"
expect_playwright_passes "$RUN_EVIDENCE/packaged-start.log" 1

# `ragon update` asks for any running `Ragon`, so it gets its own process list; and only this machine's network.
PYTHONPATH="$fixture/source" RAGON_E2E_ACCOUNTS_PYTHON="$RUN_PYTHON" RAGON_UPGRADE_E2E_KIT="$fixture/kit" \
    "${private[@]}" "${playwright[@]}" --output="$RUN_EVIDENCE/app-upgrade" app-upgrade 2>&1 |
    tee "$RUN_EVIDENCE/app-upgrade.log"
expect_playwright_passes "$RUN_EVIDENCE/app-upgrade.log" 1
finish_run
