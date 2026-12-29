#!/usr/bin/env bash
# Run with Bash 3.2 or newer.
set -euo pipefail

test_dir=$(cd "$(dirname "$0")" && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export RUN_REPO="$test_dir/.." RUN_PLATFORM=mac
export RUN_HEAD=0123456789012345678901234567890123456789
export RUN_EVIDENCE="$scratch/evidence"

cat > "$scratch/child.bash" <<'CHILD'
set -euo pipefail
source "$RUN_REPO/runs/common.bash"
start_run 1234 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
case "$1" in
    term) kill -TERM "$$" ;;
    hup) kill -HUP "$$" ;;
    int) kill -INT "$$" ;;
    unset) unset missing; printf '%s\n' "$missing" ;;
    missing-kit|wrong-kit|matching-kit)
        unset RUN_KIT
        if [[ $1 != missing-kit ]]; then
            RUN_KIT="$fixture/kit"
            mkdir "$RUN_KIT"
            kit_head=$RUN_HEAD
            if [[ $1 == wrong-kit ]]; then kit_head=1111111111111111111111111111111111111111; fi
            printf '{"head":"%s","platform":"mac"}\n' "$kit_head" > "$RUN_KIT/manifest.json"
        fi
        require_kit || exit 1
        ;;
    cleanup)
        cleanup_run() { printf '%s\n' cleaned > "$RUN_EVIDENCE/cleanup"; }
        kill -TERM "$$"
        ;;
    skipped|wrong-count|pass)
        case "$1" in
            skipped) printf '  3 passed (1s)\n  1 skipped\n' ;;
            wrong-count) printf '  2 passed (1s)\n' ;;
            pass) printf '  3 passed (1s)\n' ;;
        esac > "$fixture/tests.log"
        expect_playwright_passes "$fixture/tests.log" 3 || exit 1
        ;;
esac
finish_run
CHILD

expect() {
    local scenario=$1 expected=$2 rc=0 result=PASS last
    local run_issue=1234 run_head=$RUN_HEAD
    case "$scenario" in
        wrong-issue) run_issue=4321 ;;
        wrong-head) run_head=invalid ;;
    esac
    RUN_ISSUE=$run_issue RUN_HEAD=$run_head "$BASH" "$scratch/child.bash" "$scenario" \
        > "$scratch/out" 2>&1 || rc=$?
    if [[ $expected == 1 ]]; then
        result=FAIL
    fi
    last=$(tail -n 1 "$scratch/out")
    if [[ $rc != "$expected" ||
          $last != "RUN-RESULT issue=1234 result=$result platform=mac head=$run_head needs=none" ]]; then
        printf '%s: expected %s and exit %s, got exit %s\n' "$scenario" "$result" "$expected" "$rc" >&2
        tail -n 8 "$scratch/out" >&2
        return 1
    fi
}

expect term 1
expect hup 1
expect int 1
expect unset 1
expect wrong-issue 1
expect wrong-head 1
expect skipped 1
expect wrong-count 1
expect pass 0
expect missing-kit 1
expect wrong-kit 1
expect matching-kit 0
expect cleanup 1
test -s "$RUN_EVIDENCE/cleanup"
# The running script's header and its final PATH decide availability.
{
    printf '# tools=run-tool-5086,pytest,python3.11\n'
    printf '%s\n' 'source "$RUN_REPO/runs/common.bash"' \
        'start_run 1234 "RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none" || exit 1' \
        'echo proof-ran' 'finish_run'
} > "$scratch/tools.bash"
mkdir -p "$scratch/home/.cargo/bin"
printf '#!/bin/sh\nexit "$PYTHON_CHECK_STATUS"\n' > "$scratch/python"
chmod +x "$scratch/python"
export HOME="$scratch/home" RUN_PYTHON="$scratch/python" RUN_ISSUE=1234
rc=0
PYTHON_CHECK_STATUS=1 "$BASH" "$scratch/tools.bash" > "$scratch/out" 2>&1 || rc=$?
if [[ $rc != 75 || $(tail -n 1 "$scratch/out") != 'TOOLS-MISSING run-tool-5086 pytest python3.11' ]] ||
   grep -Eq 'RUN-RESULT|proof-ran' "$scratch/out"; then
    tail -n 8 "$scratch/out" >&2
    exit 1
fi
printf '#!/bin/sh\nexit 0\n' > "$HOME/.cargo/bin/run-tool-5086"
chmod +x "$HOME/.cargo/bin/run-tool-5086"
PYTHON_CHECK_STATUS=0 "$BASH" "$scratch/tools.bash" > "$scratch/out" 2>&1
grep -Fxq proof-ran "$scratch/out"
grep -q 'RUN-RESULT issue=1234 result=PASS' "$scratch/out"
cp "$HOME/.cargo/bin/run-tool-5086" "$HOME/.cargo/bin/npm"
export PATH="$HOME/.cargo/bin:$PATH" PYTHON_CHECK_STATUS=0

# A Linux script must refuse a kit built from another commit before it uses it.
if [[ $(uname -s) == Linux ]]; then
    mkdir "$scratch/other-kit"
    printf '{"head":"1111111111111111111111111111111111111111","platform":"linux"}\n' \
        > "$scratch/other-kit/manifest.json"
    for issue in 2540 4062 4645; do
        rc=0
        RUN_ISSUE=$issue RUN_PLATFORM=linux RUN_KIT="$scratch/other-kit" \
            "$BASH" "$test_dir/$issue.sh" > "$scratch/out" 2>&1 || rc=$?
        if [[ $rc != 1 ]] || ! grep -Fq 'RUN_KIT manifest does not match' "$scratch/out"; then
            printf '%s.sh did not refuse a kit of another commit (exit %s)\n' "$issue" "$rc" >&2
            tail -n 8 "$scratch/out" >&2
            exit 1
        fi
    done
fi
# reviewer-added test: a script that calls check_run_tools itself finds npm where only nvm has it.
if [[ $(uname -s) == Linux ]]; then
    fake="$scratch/fake"
    nvm="$scratch/home/.nvm/versions/node/v24.19.0/bin"
    mkdir -p "$fake/runs" "$fake/desktop/electron" "$fake/desktop/ui" "$fake/ragon-rs/web" "$nvm" "$scratch/bin"
    cp "$test_dir/common.bash" "$test_dir/4773.sh" "$fake/runs/"
    ln -s /usr/bin/* "$scratch/bin/" 2>/dev/null || true
    rm -f "$scratch/bin/npm"
    printf '#!/bin/sh\necho stand-in-npm\nexit 1\n' > "$nvm/npm"
    chmod +x "$nvm/npm"
    rc=0
    env HOME="$scratch/home" PATH="$scratch/bin" RUN_REPO="$fake" RUN_PLATFORM=linux \
        RUN_EVIDENCE="$scratch/evidence-4773" "$BASH" "$fake/runs/4773.sh" > "$scratch/out" 2>&1 || rc=$?
    if [[ $rc != 1 ]] || ! grep -Fxq stand-in-npm "$scratch/out"; then
        tail -n 8 "$scratch/out" >&2
        exit 1
    fi
    # Headless Linux desktop preparation extracts missing shared libraries into $fixture and switches the Chromium sandbox off only where it cannot work.
    desk="$scratch/desk"
    mkdir -p "$desk/bin" "$desk/repo/runs" "$desk/kit/resources"
    cp "$test_dir/common.bash" "$desk/repo/runs/"
    ln -s /usr/bin/* "$desk/bin/" 2>/dev/null || true
    ln -s /bin/* "$desk/bin/" 2>/dev/null || true
    rm -f "$desk/bin/xvfb-run" "$desk/bin/Xvfb" "$desk/bin/xauth" \
        "$desk/bin/apt-cache" "$desk/bin/apt-get" "$desk/bin/dpkg-deb" \
        "$desk/bin/dpkg-architecture" "$desk/bin/ldd" "$desk/bin/node" "$desk/bin/npm" \
        "$desk/bin/id" "$desk/bin/unshare"
    printf '#!/bin/sh\necho 1000\n' > "$desk/bin/id"
    printf '#!/bin/sh\nexit "${DESK_UNSHARE:-0}"\n' > "$desk/bin/unshare"
    printf '#!/bin/sh\nexit 0\n' > "$desk/kit/Ragon"
    chmod +x "$desk/kit/Ragon"
    : > "$desk/kit/resources/app.asar"
    printf '#!/bin/sh\necho "  Candidate: 1.0"\n' > "$desk/bin/apt-cache"
    cat > "$desk/bin/apt-get" <<'SH'
#!/bin/sh
if [ "$1" = "-s" ]; then
    echo "Inst libatk1.0-0t64 (2.52.0 Ubuntu)"
    exit 0
fi
if [ "$1" = "download" ]; then
    : > ./libatk1.0-0t64.deb
    exit 0
fi
exit 1
SH
    cat > "$desk/bin/dpkg-deb" <<'SH'
#!/bin/sh
mkdir -p "$3/usr/bin" "$3/usr/lib/x86_64-linux-gnu"
printf '#!/bin/sh\nexit 0\n' > "$3/usr/bin/xvfb-run"
printf '#!/bin/sh\nexit 0\n' > "$3/usr/bin/Xvfb"
printf '#!/bin/sh\nexit 0\n' > "$3/usr/bin/xauth"
chmod +x "$3/usr/bin/xvfb-run" "$3/usr/bin/Xvfb" "$3/usr/bin/xauth"
: > "$3/usr/lib/x86_64-linux-gnu/libatk-1.0.so.0"
SH
    printf '#!/bin/sh\necho x86_64-linux-gnu\n' > "$desk/bin/dpkg-architecture"
    cat > "$desk/bin/ldd" <<'SH'
#!/bin/sh
case ":${LD_LIBRARY_PATH:-}:" in
    *:/usr/lib/x86_64-linux-gnu:*|*/native/usr/lib/x86_64-linux-gnu:*) exit 0 ;;
    *) echo "	libatk-1.0.so.0 => not found"; exit 0 ;;
esac
SH
    printf '#!/bin/sh\nexit 0\n' > "$desk/bin/npm"
    cat > "$desk/bin/node" <<'SH'
#!/bin/sh
mkdir -p node_modules/electron/dist node_modules/.bin
printf '#!/bin/sh\nprintf "%%s\\n" "$*"\n' > node_modules/electron/dist/electron
: > node_modules/electron/dist/chrome-sandbox
cat > node_modules/.bin/asar <<'ASAR'
#!/bin/sh
mkdir -p "$3/.vite/build"
: > "$3/.vite/build/early-bootstrap.cjs"
ASAR
chmod +x node_modules/electron/dist/electron node_modules/.bin/asar
SH
    chmod +x "$desk/bin/apt-cache" "$desk/bin/apt-get" "$desk/bin/dpkg-deb" \
        "$desk/bin/dpkg-architecture" "$desk/bin/ldd" "$desk/bin/npm" "$desk/bin/node" \
        "$desk/bin/id" "$desk/bin/unshare"
    cat > "$desk/run.bash" <<'SH'
set -euo pipefail
source "$RUN_REPO/runs/common.bash"
start_run 4062 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir -p "$fixture/source/desktop/electron"
prepare_linux_desktop
prepare_scripted_desktop
test -f .vite/build/early-bootstrap.cjs
if [[ $DESK_SANDBOX == on ]]; then
    [[ -z ${RAGON_E2E_APP_ARGS:-} && -z ${RAGON_E2E_ELECTRON:-} ]]
else
    [[ ${RAGON_E2E_APP_ARGS:-} == "--no-sandbox" ]]
    [[ $("$RAGON_E2E_ELECTRON" app.js) == "--no-sandbox app.js" ]]
fi
finish_run
SH
    # sandbox, AppArmor restriction, exit status of the namespace trial
    for desk_case in 'on 0 0' 'off 1 0' 'off 0 1'; do
        read -r sandbox restrict trial <<< "$desk_case"
        echo "$restrict" > "$desk/restrict"
        rc=0
        env -u RAGON_E2E_APP_ARGS -u RAGON_E2E_ELECTRON \
            PATH="$desk/bin" RUN_REPO="$desk/repo" RUN_KIT="$desk/kit" RUN_PLATFORM=linux \
            RUN_ISSUE=4062 RUN_HEAD="$RUN_HEAD" RUN_EVIDENCE="$desk/evidence-$sandbox-$restrict$trial" \
            RUN_APPARMOR_RESTRICT="$desk/restrict" DESK_UNSHARE="$trial" DESK_SANDBOX="$sandbox" \
            "$BASH" "$desk/run.bash" > "$scratch/out" 2>&1 || rc=$?
        if [[ $rc != 0 ]] || ! grep -Fq "Chromium sandbox: $sandbox" "$scratch/out" ||
           ! grep -q 'RUN-RESULT issue=4062 result=PASS platform=linux' "$scratch/out"; then
            printf 'desktop case "%s" failed (exit %s)\n' "$desk_case" "$rc" >&2
            tail -n 8 "$scratch/out" >&2
            exit 1
        fi
    done
fi

printf 'Bash %s: 15 receipt cases passed\n' "$BASH_VERSION"
