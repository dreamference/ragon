#!/usr/bin/env bash
# est_minutes=4 needs=none platform=spark scope=shared tools=npm
# covers: The six desktop rows in the packaged app with its real app-server, each with its switch on and off.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 899 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
printf '%s\n' 'Not shown: the notice against an installed Mac or Windows node reached by address (#5012).'
require_kit || exit 1

pids=()
cleanup_run() {
    local pid
    for pid in ${pids[@]+"${pids[@]}"}; do
        kill "$pid" 2> /dev/null || true
        wait "$pid" 2> /dev/null || true
    done
}

copy_source desktop ragon-rs/web
prepare_linux_desktop
app=$RAGON_GATE_APP
export PATH="$PWD/node_modules/.bin:$PATH"
# The sign-in case finishes OAuth in a browser of its own.
export PLAYWRIGHT_BROWSERS_PATH="$fixture/browsers"
playwright install --only-shell chromium > "$RUN_EVIDENCE/browser.log" 2>&1

# A box without an X server program gets one in the fixture, from its own signed package source.
if ! command -v Xvfb > /dev/null; then
    mkdir "$fixture/debs" "$fixture/x"
    (cd "$fixture/debs" && apt-get download xvfb libxfont2 libfontenc1) > "$RUN_EVIDENCE/xvfb.log" 2>&1
    for package in "$fixture"/debs/*.deb; do dpkg-deb -x "$package" "$fixture/x"; done
    export PATH="$fixture/x/usr/bin:$PATH"
    LD_LIBRARY_PATH="$(dirname "$(find "$fixture/x/usr/lib" -name 'libXfont2.so.2' -print -quit)")${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    export LD_LIBRARY_PATH
fi
Xvfb -displayfd 3 -nolisten tcp -screen 0 1280x1024x24 3> "$fixture/display" 2> "$RUN_EVIDENCE/display.log" &
pids+=("$!")
for _ in {1..100}; do [[ -s $fixture/display ]] && break; sleep 0.1; done
[[ -s $fixture/display ]] || { echo 'The virtual display did not start'; exit 1; }
DISPLAY=":$(< "$fixture/display")"
export DISPLAY
# With the session bus of a logged-in desktop, the specs time out waiting for the app's page. They run without it.
unset WAYLAND_DISPLAY XAUTHORITY DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR
# The version check starts the executable directly, so it needs the same flag
# as the browser tests when the app's sandbox probe was refused.
if [[ " ${RAGON_E2E_APP_ARGS:-} " == *' --no-sandbox '* ]]; then
    mkdir "$fixture/app"
    ln -s "$(dirname "$app")/resources" "$fixture/app/resources"
    printf '#!/bin/sh\nexec "%s" --no-sandbox "$@"\n' "$app" > "$fixture/app/Ragon"
    chmod +x "$fixture/app/Ragon"
    app=$fixture/app/Ragon
    export RAGON_GATE_APP=$app
fi

# The release specs look for an unwanted notice as soon as the composer shows. The app asks its node
# later, so these cases first measure how long a wanted notice takes and then wait longer than that.
cat > e2e/issue-899.e2e.ts <<'TS'
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { appVersionLine, closeDriven, launchOverCdp, welcomed } from "./debug-port";
import { startStub } from "./real-stub";

const exe = process.env.RAGON_GATE_APP!;

async function notice(version: string, enabled: boolean, check: (seen: {
  shown: () => Promise<number>; asked: () => string[]; wait: (ms: number) => Promise<void>;
}) => Promise<void>) {
  const node = await startStub("pong", "ci", version);
  const app = await launchOverCdp(exe, { DREAMFERENCE_VLLM_HOST: node.url, RAGON_HIDDEN: "1" }, 60_000, (home) => {
    welcomed(home);
    fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
    fs.writeFileSync(path.join(home, ".ragon", "config.toml"), `[features]\ndesktop_update_notice = ${enabled}\n`);
  });
  try {
    await expect(app.page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 60_000 });
    await check({
      shown: () => app.page.getByRole("button", { name: "Copy update command" }).count(),
      asked: () => node.versionRequests,
      wait: (ms) => app.page.waitForTimeout(ms),
    });
  } finally {
    await closeDriven(app);
    await node.close();
  }
}

test("an unwanted update notice does not come late either", async () => {
  test.setTimeout(240_000);
  let took = 0;
  await notice("999.0.0", true, async ({ shown, asked }) => {
    const start = Date.now();
    await expect.poll(shown, { timeout: 30_000 }).toBe(1);
    took = Date.now() - start;
    expect(asked()).toEqual(["/ragon/v1/version"]);
  });
  const longer = Math.max(10_000, 3 * took);
  console.log(`A wanted notice took ${took} ms; the quiet cases wait ${longer} ms`);
  await notice("999.0.0", false, async ({ shown, asked, wait }) => {
    await wait(longer);
    expect(asked()).toEqual([]);
    expect(await shown()).toBe(0);
  });
  await notice(appVersionLine(exe).replace(/^Ragon /, ""), true, async ({ shown, asked, wait }) => {
    await expect.poll(asked, { timeout: 30_000 }).toEqual(["/ragon/v1/version"]);
    await wait(longer);
    expect(await shown()).toBe(0);
  });
});
TS

names=()
row() {
    local name=$1 expected=$2
    shift 2
    names+=("$name")
    # Each row has its own app homes, model stand-in and output, so the rows run side by side.
    (
        env -u RAGON_REVIEW_E2E_APP -u RAGON_MCP_SIGNIN_E2E FORCE_COLOR=0 "$@" --config=e2e/playwright.config.ts \
            --workers=1 --retries=0 --trace=off --reporter=list --output="$fixture/out-$name" \
            > "$RUN_EVIDENCE/$name.log" 2>&1 || true
        expect_playwright_passes "$RUN_EVIDENCE/$name.log" "$expected"
    ) &
    pids+=("$!")
}
real=(RAGON_REAL_E2E=1 playwright test 'real-app\.e2e\.ts$')
row approve-for-me 2 "${real[@]}" --grep 'packaged approval review switch'
row mcp-sign-in 3 RAGON_MCP_SIGNIN_E2E=1 playwright test 'mcp-signin\.e2e\.ts$'
row file-tab-edit 2 "${real[@]}" --grep 'file tab (stays|saves)'
row app-languages 4 "${real[@]}" --grep 'shares one language|labels the composer of|translates (the start screens|every Settings page)'
row app-languages-more 4 "${real[@]}" --grep 'translates (the command menu|Settings › Keyboard)|gives the place and|keeps English and hides'
row review-settings 2 RAGON_REVIEW_E2E_APP="$app" playwright test 'real-command-review\.e2e\.ts$'
row update-notice 5 "${real[@]}" --grep 'desktop update notice'
row late-notice 1 playwright test 'issue-899\.e2e\.ts$'

failed=0
for i in "${!names[@]}"; do
    # The display is the first process.
    if wait "${pids[$((i + 1))]}"; then
        echo "${names[$i]}: passed"
    else
        failed=1
        echo "${names[$i]}: FAILED"
        grep -E '^ +[0-9]+\) |Error: |^ +[0-9]+ (passed|failed|skipped)' "$RUN_EVIDENCE/${names[$i]}.log" | head -12 || true
    fi
done
pids=("${pids[0]}")
[[ $failed == 0 ]] || exit 1
finish_run
