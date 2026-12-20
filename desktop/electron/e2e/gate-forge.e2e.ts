// The release gate's E9b (scripts/auth_e2e.sh): Forgejo's "sign in with Ragon" through the node's
// own `ragon web`, in a real browser (fake-tests audit, "no end-to-end test at all": E9 drives the
// same flow with urllib on Forgejo's own port, patches cookie path matching and posts raw
// parameters to the legacy authorize route, so a break in the page, the redirect or the cookie
// path never fails it). Here a real Chromium, with no cookie shortcut:
//   1. signs in to `ragon web` itself on `<web>/signin` as the gate's test user (the form, not a
//      token): `/forge/` is behind that sign-in, so a fresh browser is refused (HTTP 401) there,
//   2. opens `<web>/forge/user/oauth2/ragon` (Forgejo, served under /forge/ by `ragon web`), lands
//      on the accounts authorize page (the sign-in form shows only when that page asks for it) and
//      presses Allow,
//   3. is sent back to Forgejo's callback under /forge/, which exchanges the code with the accounts
//      service itself, and ends on a Forgejo dashboard under /forge/; a reload keeps it.
// The mount signs in to Forgejo itself as the configured forge owner and keeps Forgejo's session
// on the server (it strips upstream Set-Cookie headers), so the browser holds no Forgejo cookie
// and the dashboard names the forge owner: the gate checks the dashboard and the reload, never a
// Forgejo cookie in the browser.
// Runs on the gate's client with a virtual display (`xvfb-run`), like E7. Skipped unless the gate
// sets RAGON_GATE_E7_DIR (a mode-700 folder holding `user` and `pass`).
//   RAGON_GATE_NODE       the primary's name (required); Forgejo is at http://<name>.local:3100/forge/
//   RAGON_GATE_FORGE_URL  the node's `ragon web` origin when it is not that
// The page is served by the node's own certificate or plain HTTP on the LAN, so certificate errors
// are ignored in the browser (the gate's E5 and E8 check the CA); the Forgejo-to-gate leg is real.
import { expect, test } from "@playwright/test";
import { credentials } from "./debug-port";

const dir = process.env.RAGON_GATE_E7_DIR ?? "";
test.skip(!dir, "the release gate's E9b only (scripts/auth_e2e.sh sets RAGON_GATE_E7_DIR)");

test("E9b: Forgejo signs the test user in through ragon web's /forge/ after Allow", async ({ browser }) => {
  test.setTimeout(180_000);
  const node = process.env.RAGON_GATE_NODE ?? "";
  expect(node, "RAGON_GATE_NODE").not.toBe("");
  const origin = (process.env.RAGON_GATE_FORGE_URL || `http://${node}.local:3100`).replace(/\/+$/, "");
  const { user, password } = credentials(dir);
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  const page = await context.newPage();
  try {
    // `ragon web` first: the protected /forge/ mount answers 401 to a browser that is not signed in.
    await page.goto(`${origin}/signin`);
    await expect(page.locator("#signin:not([hidden])")).toBeVisible({ timeout: 60_000 });
    await page.locator("#username").fill(user);
    await page.locator("#password").fill(password);
    await page.locator("#do-signin").click();
    await expect(page.locator("#done:not([hidden])")).toBeVisible({ timeout: 60_000 });
    // Forgejo's "sign in with Ragon" start, now past the web sign-in.
    const start = await page.goto(`${origin}/forge/user/oauth2/ragon`);
    expect(start?.status(), "the OAuth start is not refused by ragon web").not.toBe(401);
    // The accounts authorize page: it may ask for the password again before the Allow button.
    await expect(page.locator("#do-allow, #do-signin").first()).toBeVisible({ timeout: 60_000 });
    if (await page.locator("#do-signin").isVisible()) {
      await page.locator("#username").fill(user);
      await page.locator("#password").fill(password);
      await page.locator("#do-signin").click();
    }
    await expect(page.locator("#do-allow")).toBeVisible({ timeout: 60_000 });
    await page.locator("#do-allow").click();
    // Back under /forge/ on Forgejo's callback, which lands on its signed-in dashboard.
    await page.waitForURL((url) => url.pathname.startsWith("/forge/") && !url.pathname.includes("/user/login"), {
      timeout: 90_000,
    });
    await page.goto(`${origin}/forge/`);
    await expect(page).toHaveTitle(/ - Dashboard/i, { timeout: 60_000 });
    // A reload (a new request) keeps the session, which the mount holds server-side.
    await page.reload();
    await expect(page).toHaveTitle(/ - Dashboard/i);
  } finally {
    await context.close();
  }
});
