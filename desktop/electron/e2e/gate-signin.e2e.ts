// The release build and the manual E7 gate (scripts/auth_e2e.sh): the PACKAGED app's sign-in form,
// on a client machine with a virtual display (`xvfb-run`), with no person at the screen. The app
// signs in as the gate's own test user (made by `ragon-admin node user add`, never an admin, never
// created from here: the form is used in its "sign in" mode only), signs out, and its version (what
// the About panel shows: `app.getVersion()`, which `Ragon --version` prints) is the release's.
//
// The packaged app's fuses turn off Node's inspector, so Playwright's `_electron.launch` cannot drive
// it: the app is started with Chromium's `--remote-debugging-port=0` and its window is reached over
// the DevTools protocol (`chromium.connectOverCDP`). HOME and CODEX_HOME are fresh, so the client is
// no node and remembers none; `RAGON_NODE` pins the test node by name (never an address).
//
// Skipped unless the gate sets RAGON_GATE_E7_DIR: a mode-700 folder holding `user` and `pass` (the
// password is read from the file, never from an argument or the environment, and never printed).
// The release build uses scripts/desktop_signin_release_check.py to start a local fixture and
// requires this spec to pass. The manual gate supplies a separate test node.
//   RAGON_GATE_NODE     the test node's name (required)
//   RAGON_GATE_VERSION  the release version the app must report (required)
//   RAGON_GATE_APP      the packaged executable (default: the installed app; debug-port.ts)
// The debug-port plumbing (executable, endpoint, scratch profile, ending the app by its pid) is
// debug-port.ts, shared with node-pieces.e2e.ts and the same on Windows, macOS and Linux.
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import appConfig from "../app.json";
import { dataFolder } from "../src/data-folder";
import { appVersionLine, closeDriven, credentials, launchOverCdp, packagedApp, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const dir = process.env.RAGON_GATE_E7_DIR ?? "";
test.skip(!dir, "the release gate's E7 only (scripts/auth_e2e.sh sets RAGON_GATE_E7_DIR)");

test("E7: the packaged app signs in on the test node, signs out, and reports the release version", async () => {
  test.setTimeout(180_000);
  const node = process.env.RAGON_GATE_NODE ?? "";
  const version = process.env.RAGON_GATE_VERSION ?? "";
  expect(node, "RAGON_GATE_NODE").not.toBe("");
  expect(version, "RAGON_GATE_VERSION").not.toBe("");
  const { user, password } = credentials(dir);
  const exe = packagedApp();

  // The version the About panel shows is app.getVersion(), which `--version` prints first.
  expect(appVersionLine(exe)).toBe(`Ragon ${version}`);

  let app: DrivenApp | null = null;
  try {
    app = await launchOverCdp(exe, { RAGON_NODE: node }, 60_000, (home) => {
      // Onboarding has its own specs and would cover the account menu after sign-in.
      const data = dataFolder(process.platform, homeEnv(home), appConfig.identifier);
      if (!data) throw new Error("could not locate the app's scratch profile");
      fs.mkdirSync(data, { recursive: true });
      fs.writeFileSync(path.join(data, "prefs.json"), JSON.stringify({ welcomed: true }));
    });
    const page = app.page;
    // The sign-in face: accounts on, nobody signed in, this machine is not the node.
    await expect(page.locator(".account-gate #account-username")).toBeVisible({ timeout: 90_000 });
    await page.locator("#account-username").fill(user);
    await page.locator("#account-password").fill(password);
    await page.locator(".account-gate button[type=submit]").click();
    await expect(page.locator(".account-gate")).toHaveCount(0, { timeout: 60_000 });
    // The account menu shows the signed-in user and offers Log out.
    await page.getByRole("button", { name: "Account", exact: true }).click({ timeout: 60_000 });
    const menu = page.getByRole("menu", { name: "Account", exact: true });
    await expect(menu.locator(".account-line")).toContainText(user);
    await menu.getByRole("menuitem", { name: "Log out", exact: true }).click();
    await expect(page.locator(".account-gate #account-username")).toBeVisible({ timeout: 60_000 });
  } finally {
    await closeDriven(app);
  }
});
