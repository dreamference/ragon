// The release build and the manual E7 gate (scripts/auth_e2e.sh): the PACKAGED app's sign-in form,
// on a client machine with a virtual display (`xvfb-run`), with no person at the screen. The app
// signs in as the gate's own test user (made by `ragon-admin node user add`, never an admin, never
// created from here: the form is used in its "sign in" mode only), signs out, and its version (what
// the About panel shows: `app.getVersion()`, which `Ragon --version` prints) is the release's.
//
// The packaged app's fuses turn off Node's inspector, so Playwright's `_electron.launch` cannot drive
// it: the app is started with Chromium's `--remote-debugging-port=0` and its window is reached over
// the DevTools protocol (`chromium.connectOverCDP`). HOME and CODEX_HOME are fresh, so the client is
// no node and has no primary; the test node is confirmed before the app starts, by its name (never an address),
// or at DREAMFERENCE_VLLM_HOST where that names the server (the release build's fixture, which nothing advertises).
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
import path from "node:path";
import { appVersionLine, closeDriven, confirmPrimary, credentials, launchOverCdp, packagedApp, terminalRagon, terminalSignIn, welcomed, type DrivenApp } from "./debug-port";
import { storedSignIn } from "../src/stored-sign-in";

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
  const primary = process.env.DREAMFERENCE_VLLM_HOST || node;

  // The first line of `--version` and the About panel both use the packaged release stamp.
  expect(appVersionLine(exe)).toBe(`Ragon ${version}`);

  let app: DrivenApp | null = null;
  try {
    app = await launchOverCdp(exe, {}, 60_000, (home) => {
      welcomed(home);
      confirmPrimary(exe, primary, home);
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
      await expect(page.locator(".avatar-menu .account-name")).toContainText(user, { timeout: 60_000 });
      await expect(logOut).toBeVisible();
      await page.keyboard.press("Escape");
    };
    /** Signed out: the sign-in face is up and no Log out item exists. */
    const expectSignedOut = async () => {
      await expect(gate).toBeVisible({ timeout: 90_000 });
      await expect(logOut).toHaveCount(0);
    };
    /** A sign-out forgets the primary too: the window asks about the one it finds, and the yes brings the sign-in face. */
    const confirmAgain = async () => {
      await expect(page.locator(".account-gate .primary-print")).toBeVisible({ timeout: 90_000 });
      await expect(gate).toHaveCount(0);
      expect(loginStored(), "a sign-out removes the stored login").toBe(false);
      await page.locator(".account-gate").getByRole("button", { name: "Continue", exact: true }).click();
      await expectSignedOut();
    };
    const { home } = app;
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
    /** Whether the home holds a login: the sign-in and the record of the primary it belongs to. */
    const loginStored = (): boolean => storedSignIn(path.join(home, ".ragon")) !== null;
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
    // A reload keeps the signed-in state.
    await page.reload();
    await expectSignedIn();
    await accountButton.click();
    await logOut.click();
    await confirmAgain();
    expect(await serverAccount(), "the app-server is signed out after sign-out").toBeNull();
    // A sign-in made in a terminal reaches the running app, and a sign-out there as well; nobody touches the window.
    terminalSignIn(exe, primary, home, user, password);
    await expect.poll(serverAccount, { timeout: 60_000, intervals: [1_000] }).toBe(user);
    await expectSignedIn();
    terminalRagon(exe, home, ["logout"]);
    await confirmAgain();
    expect(await serverAccount(), "a sign-out in a terminal signs the app-server out").toBeNull();
    // A refused sign-in with the reload in flight signs nobody in.
    await signInThenReload(user, `${password}x-wrong`);
    await page.waitForLoadState("load");
    // Hold for twice the measured time of a real sign-in (at least 8 s): the refused request has then finished.
    const hold = Math.max(8_000, 2 * latency);
    const until = Date.now() + hold;
    while (Date.now() < until) {
      expect(await serverAccount(), "a refused sign-in with a reload in flight signs nobody in").toBeNull();
      await page.waitForTimeout(1_000);
    }
    expect(loginStored(), "a refused sign-in stores nothing").toBe(false);
    await expectSignedOut();
    // A correct sign-in with the reload in flight loses nothing: nothing is resubmitted, and the node
    // finishes the request the page left behind.
    await signInThenReload(user, password);
    await page.waitForLoadState("load");
    await expect.poll(serverAccount, { timeout: 90_000, intervals: [1_000] }).toBe(user);
    expect(loginStored(), "the in-flight sign-in stored its login").toBe(true);
    await page.reload();
    await expectSignedIn();
    // Sign out last; a reload after it asks about the primary again and shows no account.
    await accountButton.click();
    await logOut.click();
    await expect(page.locator(".account-gate .primary-print")).toBeVisible({ timeout: 90_000 });
    await page.reload();
    await confirmAgain();
  } finally {
    await closeDriven(app);
  }
});
