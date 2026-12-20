// The release gate's E9b (scripts/auth_e2e.sh): Forgejo's "sign in with Ragon" through the node's
// own `ragon web`, in a real browser (fake-tests audit, "no end-to-end test at all": E9 drives the
// same flow with urllib on Forgejo's own port, patches cookie path matching and posts raw
// parameters to the legacy authorize route, so a break in the page, the redirect or the cookie
// path never fails it). Here a real Chromium, with no cookie shortcut:
//   1. opens `<web>/forge/user/oauth2/ragon` (Forgejo, served under /forge/ by `ragon web`),
//   2. lands on the accounts authorize page, signs in as the gate's test user (the form, not a
//      token) and presses Allow,
//   3. is sent back to Forgejo's callback under /forge/, which exchanges the code with the
//      accounts service itself, and ends on the signed-in Forgejo dashboard, whose title names the
//      user; a reload keeps the session (the cookies carry the /forge/ path).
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
    await page.goto(`${origin}/forge/user/oauth2/ragon`);
    // The accounts authorize page: nobody is signed in on this browser, so the sign-in form shows.
    await expect(page.locator("#username")).toBeVisible({ timeout: 60_000 });
    await page.locator("#username").fill(user);
    await page.locator("#password").fill(password);
    await page.locator("#do-signin").click();
    // Signed in: the request is reviewed, then allowed.
    await expect(page.locator("#do-allow")).toBeVisible({ timeout: 60_000 });
    await page.locator("#do-allow").click();
    // Back under /forge/ on Forgejo, signed in as the user.
    await page.waitForURL((url) => url.pathname.startsWith("/forge/") && !url.pathname.includes("/user/login"), {
      timeout: 90_000,
    });
    await page.goto(`${origin}/forge/`);
    await expect(page).toHaveTitle(new RegExp(`^${user} - Dashboard`, "i"), { timeout: 60_000 });
    // The session is the cookie Forgejo set for /forge/: a reload (a new request) keeps it.
    await page.reload();
    await expect(page).toHaveTitle(new RegExp(`^${user} - Dashboard`, "i"));
    const cookies = await context.cookies();
    expect(cookies.some((c) => c.path.startsWith("/forge"))).toBe(true);
  } finally {
    await context.close();
  }
});
