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
  test.setTimeout(420_000);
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
    // A fresh profile gets the first-run page over the window; put it away as a person does. It can also flash up
    // before the account is read and give way to the sign-in face by itself: then its button is gone, not late.
    const welcome = page.getByRole("dialog", { name: "Welcome to Ragon" });
    await page.addLocatorHandler(welcome, async () => {
      await welcome.getByRole("button", { name: "Not now", exact: true }).click({ timeout: 5_000 }).catch(() => undefined);
    });
    // The sign-in face: accounts on, nobody signed in, this machine is not the node.
    await expect(page.locator(".account-gate #account-username")).toBeVisible({ timeout: 90_000 });
    const gate = page.locator(".account-gate #account-username");
    const submit = ".account-gate button[type=submit]";
    const accountButton = page.getByRole("button", { name: "Account", exact: true });
    const logOut = page.getByRole("menuitem", { name: "Log out" });
    /** Signed in as `user`: the sidebar's Account menu names them and offers Log out; the gate is gone. */
    const expectSignedIn = async () => {
      await expect(page.locator(".account-gate")).toHaveCount(0, { timeout: 60_000 });
      await accountButton.click();
      await expect(page.locator(".avatar-menu .account-line")).toContainText(user, { timeout: 60_000 });
      await expect(logOut).toBeVisible();
      await page.keyboard.press("Escape");
    };
    /** Signed out: the sign-in face is up and no Log out item exists. */
    const expectSignedOut = async () => {
      await expect(gate).toBeVisible({ timeout: 90_000 });
      await expect(logOut).toHaveCount(0);
    };
    const authFile = path.join(app.home, ".ragon", "auth.json");
    /**
     * The RUNNING app-server's own account (`account/read` over the page's bridge, not the gate: the gate
     * is drawn from `ragon login status`, which reads auth.json from disk). Resolves with the user's name
     * (`account.email`) or null. The reply is matched by its id; a page that reloads drops the listener with it.
     */
    let probe = 0;
    const askServerAccount = async (): Promise<string | null> => {
      const id = `e7-account-read-${++probe}`;
      return page.evaluate(
        (wanted) =>
          new Promise<string | null>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error("the app-server did not answer account/read")), 10_000);
            window.addEventListener("message", function onMessage(event: MessageEvent) {
              const data = event.data as { channel?: string; payload?: { id?: unknown; result?: { account?: { email?: string | null } | null }; error?: unknown } } | null;
              if (data?.channel !== "work://message" || data.payload?.id !== wanted) return;
              window.removeEventListener("message", onMessage);
              clearTimeout(timer);
              if (data.payload.error) reject(new Error(`account/read failed: ${JSON.stringify(data.payload.error)}`));
              else resolve(data.payload.result?.account?.email ?? null);
            });
            (window as any).electronBridge.sendMessageFromView({ type: "work/send", message: { id: wanted, method: "account/read", params: {} } }).catch(reject);
          }),
        id,
      );
    };
    /** `askServerAccount`, asked again while the page is still starting the app-server (not running, not initialized). */
    const serverAccount = async (): Promise<string | null> => {
      const until = Date.now() + 60_000;
      for (;;) {
        try {
          return await askServerAccount();
        } catch (error) {
          if (Date.now() > until) throw error;
          await page.waitForTimeout(500);
        }
      }
    };
    /** Whether auth.json holds a login for its active node; a sign-out empties that entry and keeps the file (patch 0041). */
    const loginStored = (): boolean => {
      if (!fs.existsSync(authFile)) return false;
      const doc = JSON.parse(fs.readFileSync(authFile, "utf8")) as { version?: number; active?: string; entries?: Record<string, unknown> };
      return doc.version === 2 ? Boolean(doc.entries?.[doc.active ?? ""]) : true;
    };
    /** The sign-in is sent to the main process and the page navigates in the SAME script task: it is in flight when the page goes. */
    const signInThenReload = (name: string, pass: string) =>
      page.evaluate(
        ([u, p]) => {
          void (window as any).electronBridge.sendMessageFromView({ type: "account/signIn", mode: "signIn", username: u, password: p });
          location.reload();
        },
        [name, pass],
      );
    // Reload guard (patch 0042): a reload at the sign-in face signs nobody in.
    await expectSignedOut();
    expect(await serverAccount(), "the app-server starts signed out").toBeNull();
    await page.reload();
    await expectSignedOut();
    // A real sign-in through the form, timed; then sign out (which removes the stored login).
    await page.locator("#account-username").fill(user);
    await page.locator("#account-password").fill(password);
    const began = Date.now();
    await page.locator(submit).click();
    await expectSignedIn();
    const latency = Date.now() - began;
    expect(await serverAccount(), "the running app-server holds the account").toBe(user);
    expect(loginStored(), "the sign-in stores its login in CODEX_HOME/auth.json").toBe(true);
    const stored = fs.readFileSync(authFile);
    // A reload keeps the signed-in state.
    await page.reload();
    await expectSignedIn();
    await accountButton.click();
    await logOut.click();
    await expectSignedOut();
    expect(loginStored(), "sign-out removes the stored login").toBe(false);
    const signedOut = fs.existsSync(authFile) ? fs.readFileSync(authFile) : null;
    expect(await serverAccount(), "the app-server is signed out after sign-out").toBeNull();
    // The discriminator for the guard. The login is back on disk but the app-server has not loaded it.
    // The page is NOT reloaded here (the gate would read the file and go away); only the app-server's
    // own account counts. A refused sign-in with the reload in flight must not make the server reload its
    // auth from disk: with the guard reverted it does, and the account turns into the stored user.
    fs.writeFileSync(authFile, stored, { mode: 0o600 });
    expect(await serverAccount(), "restoring the file alone does not sign the running server in").toBeNull();
    await signInThenReload(user, `${password}x-wrong`);
    await page.waitForLoadState("load");
    // Hold for twice the measured time of a real sign-in (at least 8 s): the refused request has then finished.
    const hold = Math.max(8_000, 2 * latency);
    const until = Date.now() + hold;
    while (Date.now() < until) {
      expect(await serverAccount(), "a refused sign-in with a reload in flight signs nobody in").toBeNull();
      await page.waitForTimeout(1_000);
    }
    // Back to a clean disk: the gate reads it again.
    if (signedOut) fs.writeFileSync(authFile, signedOut, { mode: 0o600 });
    else fs.rmSync(authFile, { force: true });
    await page.reload();
    await expectSignedOut();
    // A correct sign-in with the reload in flight loses nothing: nothing is resubmitted, and the node
    // finishes the request the page left behind.
    await signInThenReload(user, password);
    await page.waitForLoadState("load");
    await expect.poll(serverAccount, { timeout: 90_000, intervals: [1_000] }).toBe(user);
    expect(loginStored(), "the in-flight sign-in stored its login").toBe(true);
    await page.reload();
    await expectSignedIn();
    // Sign out last; a reload after it shows the face and no account.
    await accountButton.click();
    await logOut.click();
    await expectSignedOut();
    await page.reload();
    await expectSignedOut();
  } finally {
    await closeDriven(app);
  }
});
