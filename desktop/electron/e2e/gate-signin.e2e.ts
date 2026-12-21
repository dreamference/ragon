// The release gate's E7 (scripts/auth_e2e.sh): the PACKAGED app's sign-in form against a test node,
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
//   RAGON_GATE_NODE     the test node's name (required)
//   RAGON_GATE_VERSION  the release version the app must report (required)
//   RAGON_GATE_APP      the packaged executable (default: `ragon-app` on PATH, the installed app)
import { chromium, expect, test, type Browser, type Page } from "@playwright/test";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { homeEnv } from "./node-bin";

const dir = process.env.RAGON_GATE_E7_DIR ?? "";
test.skip(!dir, "the release gate's E7 only (scripts/auth_e2e.sh sets RAGON_GATE_E7_DIR)");

/** The packaged executable: RAGON_GATE_APP, else the installed `ragon-app` with its links resolved. */
function packagedApp(): string {
  const named = process.env.RAGON_GATE_APP;
  if (named) return named;
  const found = execFileSync("sh", ["-c", "command -v ragon-app"], { encoding: "utf8" }).trim();
  return fs.realpathSync(found);
}

/** Waits for the line Chromium prints once its DevTools endpoint listens, and returns the endpoint. */
function devtoolsEndpoint(child: ChildProcess, ms: number): Promise<string> {
  return new Promise((resolve, reject) => {
    let seen = "";
    const timer = setTimeout(() => reject(new Error("the app printed no DevTools endpoint")), ms);
    child.stderr?.on("data", (chunk: Buffer) => {
      seen = (seen + chunk.toString("utf8")).slice(-8192);
      const match = /DevTools listening on (ws:\/\/\S+)/.exec(seen);
      if (match) {
        clearTimeout(timer);
        resolve(match[1]);
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`the app exited (${code}) before its DevTools endpoint listened`));
    });
  });
}

/** The app window (app://-/index.html): already open, or the next page that is it. */
async function appWindow(browser: Browser, ms: number): Promise<Page> {
  const isApp = (page: Page) => page.url().startsWith("app://-/");
  const context = browser.contexts()[0];
  if (!context) throw new Error("the app has no browser context");
  const page = context.pages().find(isApp) ?? context.pages()[0] ?? (await context.waitForEvent("page", { timeout: ms }));
  // A window may open on about:blank before it loads the app's page.
  await page.waitForURL(/^app:\/\/-\//, { timeout: ms });
  return page;
}

test("E7: the packaged app signs in on the test node, signs out, and reports the release version", async () => {
  test.setTimeout(180_000);
  const node = process.env.RAGON_GATE_NODE ?? "";
  const version = process.env.RAGON_GATE_VERSION ?? "";
  expect(node, "RAGON_GATE_NODE").not.toBe("");
  expect(version, "RAGON_GATE_VERSION").not.toBe("");
  const user = fs.readFileSync(path.join(dir, "user"), "utf8").trim();
  const password = fs.readFileSync(path.join(dir, "pass"), "utf8").replace(/\n$/, "");
  const exe = packagedApp();

  // The version the About panel shows is app.getVersion(), which `--version` prints first.
  const versionLine = execFileSync(exe, ["--version"], { encoding: "utf8", timeout: 30_000 }).split("\n")[0].trim();
  expect(versionLine).toBe(`Ragon ${version}`);

  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-gate-e7-"));
  const env: NodeJS.ProcessEnv = { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), XDG_CONFIG_HOME: path.join(home, ".config"), RAGON_NODE: node, LANG: "en_US.UTF-8", LANGUAGE: "en" };
  delete env.RAGON_GATE_E7_DIR;
  const child = spawn(exe, ["--remote-debugging-port=0"], { env, stdio: ["ignore", "ignore", "pipe"] });
  let browser: Browser | null = null;
  try {
    browser = await chromium.connectOverCDP(await devtoolsEndpoint(child, 60_000));
    const page = await appWindow(browser, 60_000);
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
    const authFile = path.join(env.CODEX_HOME as string, "auth.json");
    /**
     * The RUNNING app-server's own account (`account/read` over the page's bridge, not the gate: the gate
     * is drawn from `ragon login status`, which reads auth.json from disk). Resolves with the user's name
     * or null. The reply is matched by its id; a page that reloads drops the listener with it.
     */
    let probe = 0;
    const serverAccount = async (): Promise<string | null> => {
      const id = `e7-account-read-${++probe}`;
      return page.evaluate(
        (wanted) =>
          new Promise<string | null>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error("the app-server did not answer account/read")), 30_000);
            window.addEventListener("message", function onMessage(event: MessageEvent) {
              const data = event.data as { channel?: string; payload?: { id?: unknown; result?: { account?: { username?: string } | null }; error?: unknown } } | null;
              if (data?.channel !== "work://message" || data.payload?.id !== wanted) return;
              window.removeEventListener("message", onMessage);
              clearTimeout(timer);
              if (data.payload.error) reject(new Error("account/read failed"));
              else resolve(data.payload.result?.account?.username ?? null);
            });
            void (window as any).electronBridge.sendMessageFromView({ type: "work/send", message: { id: wanted, method: "account/read", params: {} } });
          }),
        id,
      );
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
    expect(fs.existsSync(authFile), "the sign-in stores its login in CODEX_HOME/auth.json").toBe(true);
    const stored = fs.readFileSync(authFile);
    // A reload keeps the signed-in state.
    await page.reload();
    await expectSignedIn();
    await accountButton.click();
    await logOut.click();
    await expectSignedOut();
    expect(fs.existsSync(authFile), "sign-out removes the stored login").toBe(false);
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
    fs.rmSync(authFile, { force: true });
    await page.reload();
    await expectSignedOut();
    // A correct sign-in with the reload in flight loses nothing: nothing is resubmitted, and the node
    // finishes the request the page left behind.
    await signInThenReload(user, password);
    await page.waitForLoadState("load");
    await expect.poll(serverAccount, { timeout: 90_000, intervals: [1_000] }).toBe(user);
    expect(fs.existsSync(authFile), "the in-flight sign-in stored its login").toBe(true);
    await page.reload();
    await expectSignedIn();
    // Sign out last; a reload after it shows the face and no account.
    await accountButton.click();
    await logOut.click();
    await expectSignedOut();
    await page.reload();
    await expectSignedOut();
  } finally {
    await browser?.close().catch(() => undefined);
    // Ended by its pid: SIGTERM, and SIGKILL if it has not exited within five seconds.
    if (child.exitCode === null && child.signalCode === null) {
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGTERM");
      const timer = setTimeout(() => child.kill("SIGKILL"), 5_000);
      await exited;
      clearTimeout(timer);
    }
    fs.rmSync(home, { recursive: true, force: true });
  }
});
