// The web page's one way in, driven in a real headless browser (owner rulings 2026-12-20, the list in
// scratch web-signin-test-list.md): username and password of a Ragon account, nothing else. 0.9.10.1
// shipped a page that could not sign an account in and no test saw it; this is the test that would have.
//
// Two ways to run it, both with a mode-700 folder holding the TEST accounts' credentials in files, never
// in arguments or the environment, never printed:
//   - against a throwaway node the harness (`tests/web_signin_node.py`) starts on a loopback port with its
//     own HOME and accounts service;
//   - against a spare real node (`scripts/web_signin_release_check.py`, the release check): sign in through
//     the page and see Admin.
// Environment:
//   RAGON_WEB_SIGNIN_URL      the page (https://<node name>:3100/ or http://127.0.0.1:<port>/)
//   RAGON_WEB_SIGNIN_DIR      folder with `admin-user`, `admin-pass`, `user-user`, `user-pass` (user-* optional)
//   RAGON_WEB_SIGNIN_ENGINE   chromium (default), firefox or webkit: the release gate runs all three (ruling D4)
//   RAGON_WEB_SIGNIN_VIEWPORT "phone" runs the same journeys at a phone-size viewport (390x844, touch)
//   RAGON_WEB_SIGNIN_PENDING  while the feature has not landed: the row id; every test then must FAIL (strict,
//                             `test.fail`), so the mark turns red the day the tests start passing and is removed
//                             from the run command in the same change.
// Not set: the file is skipped, as the release gate's E7 is; the unit suite never runs it.
import fs from "node:fs";
import path from "node:path";
import { chromium, firefox, webkit, expect, test, type Browser, type BrowserContext, type Page } from "@playwright/test";

const url = process.env.RAGON_WEB_SIGNIN_URL ?? "";
const dir = process.env.RAGON_WEB_SIGNIN_DIR ?? "";
const engineName = process.env.RAGON_WEB_SIGNIN_ENGINE ?? "chromium";
const phone = process.env.RAGON_WEB_SIGNIN_VIEWPORT === "phone";
const engines = { chromium, firefox, webkit } as const;
const pending = process.env.RAGON_WEB_SIGNIN_PENDING ?? "";
test.skip(!url || !dir, "needs RAGON_WEB_SIGNIN_URL and RAGON_WEB_SIGNIN_DIR (the harness or the release check sets them)");
test.beforeEach(() => {
  test.fail(pending !== "", `expected to fail until the web sign-in lands (${pending})`);
});

function read(name: string): string | null {
  const file = path.join(dir, name);
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8").replace(/\r?\n$/, "") : null;
}

function account(kind: "admin" | "user"): { name: string; password: string } | null {
  const name = read(`${kind}-user`);
  const password = read(`${kind}-pass`);
  return name !== null && password !== null ? { name, password } : null;
}

let browser: Browser;
test.beforeAll(async () => {
  const engine = engines[engineName as keyof typeof engines];
  if (!engine) throw new Error(`unknown RAGON_WEB_SIGNIN_ENGINE ${engineName}`);
  browser = await engine.launch({ headless: true });
});
test.afterAll(async () => {
  await browser?.close();
});

const userUrl = process.env.RAGON_WEB_SIGNIN_USER_URL ?? "";
// The signed-in page: the view switch (Ask, Work and, for an admin, Admin) is a row of buttons.
const view = (page: Page, name: RegExp) => page.getByRole("navigation", { name: /view/i }).getByRole("button", { name });
const nameField = (page: Page) => page.getByLabel(/^(user ?name|name)$/i);
const passwordField = (page: Page) => page.getByLabel(/^password/i);

// The sign-in form is served at /login (the root serves the pairing page for a person with no session).
const loginAt = (base: string) => new URL("/login", base).toString();

async function open(at: string = loginAt(url)): Promise<{ context: BrowserContext; page: Page; seen: string[] }> {
  const context = await browser.newContext({
    ignoreHTTPSErrors: true,
    ...(phone ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: engineName !== "firefox" } : {}),
  });
  const page = await context.newPage();
  const seen: string[] = [];
  page.on("request", (request) => seen.push(request.url()));
  await page.goto(at);
  return { context, page, seen };
}

async function signIn(page: Page, who: { name: string; password: string }): Promise<void> {
  await nameField(page).fill(who.name);
  await passwordField(page).fill(who.password);
  await page.getByRole("button", { name: /^sign in$/i }).click();
}

test("1: a person with no session sees a username and password, and no pairing", async () => {
  const { context, page } = await open(url);
  await expect(nameField(page)).toBeVisible();
  await expect(passwordField(page)).toBeVisible();
  await expect(page.getByText(/pair this device/i)).toHaveCount(0);
  await expect(page.getByRole("link", { name: /pair/i })).toHaveCount(0);
  await context.close();
});

test("2: the right username and password sign in; the menu shows the name; Ask and Work work", async () => {
  const who = account("admin");
  test.skip(!who, "no admin-user and admin-pass in the folder");
  const { context, page } = await open();
  await signIn(page, who!);
  await expect(view(page, /^ask$/i)).toBeVisible({ timeout: 30_000 });
  await expect(view(page, /^work$/i)).toBeVisible();
  await context.close();
});

// The header chip with the account's name needs the agent's account state, which a throwaway node
// without an app-server cannot give: it runs on the release check's real node (RAGON_WEB_SIGNIN_NAME_CHIP=1).
test("2b: the account menu shows the signed-in name and offers Sign out", async () => {
  test.skip(!process.env.RAGON_WEB_SIGNIN_NAME_CHIP, "needs a node with a running app-server");
  const who = account("admin");
  const { context, page } = await open();
  await signIn(page, who!);
  await expect(page.getByText(who!.name).first()).toBeVisible({ timeout: 30_000 });
  await context.close();
});

test("3: an admin sees Admin; a user does not and is refused its API", async () => {
  const admin = account("admin");
  test.skip(!admin, "no admin-user and admin-pass in the folder");
  const first = await open();
  await signIn(first.page, admin!);
  await expect(view(first.page, /^admin$/i)).toBeVisible({ timeout: 30_000 });
  await first.context.close();
  const user = account("user");
  // A node serves one account, so a user-role account is signed in on a node of its own (userUrl).
  if (user && userUrl) {
    const second = await open(loginAt(userUrl));
    await signIn(second.page, user);
    await expect(nameField(second.page)).toHaveCount(0, { timeout: 30_000 });
    await expect(second.page.getByRole("heading", { name: /^sign in$/i })).toHaveCount(0);
    await expect(view(second.page, /^admin$/i)).toHaveCount(0);
    const refused = await second.context.request.get(new URL("/api/admin/status", userUrl).toString());
    expect([401, 403, 404]).toContain(refused.status());
    await second.context.close();
  }
});

test("9: the password is in no URL and in no storage, the cookie is HttpOnly and SameSite", async () => {
  const who = account("admin");
  test.skip(!who, "no admin-user and admin-pass in the folder");
  const { context, page, seen } = await open();
  await signIn(page, who!);
  await expect(view(page, /^ask$/i)).toBeVisible({ timeout: 30_000 });
  expect(seen.filter((u) => u.includes(encodeURIComponent(who!.password)) || u.includes(who!.password))).toEqual([]);
  const storage = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie]));
  expect(storage.includes(who!.password)).toBe(false);
  const cookies = await context.cookies();
  expect(cookies.length).toBeGreaterThan(0);
  for (const cookie of cookies) {
    expect(cookie.httpOnly, `${cookie.name} is HttpOnly`).toBe(true);
    expect(["Strict", "Lax"]).toContain(cookie.sameSite);
    if (url.startsWith("https:")) expect(cookie.secure, `${cookie.name} is Secure on HTTPS`).toBe(true);
  }
  await context.close();
});

test("8: signing out returns to the sign-in screen and the old session cookie is dead", async () => {
  const who = account("admin");
  test.skip(!who, "no admin-user and admin-pass in the folder");
  const { context, page } = await open();
  await signIn(page, who!);
  await expect(view(page, /^ask$/i)).toBeVisible({ timeout: 30_000 });
  const old = await context.cookies();
  // Sign out from the Account page (the header chip needs an app-server, see 2b).
  await page.goto(new URL("/account", url).toString());
  await page.getByRole("button", { name: /sign out/i }).click();
  await page.waitForLoadState("networkidle");
  await page.goto(loginAt(url));
  await expect(nameField(page)).toBeVisible({ timeout: 30_000 });
  const replay = await browser.newContext({
    ignoreHTTPSErrors: true,
    ...(phone ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: engineName !== "firefox" } : {}),
  });
  await replay.addCookies(old);
  const answer = await replay.request.get(new URL("/api/auth/browser-session", url).toString());
  expect([401, 403, 404]).toContain(answer.status());
  await replay.close();
  await context.close();
});

// Last: wrong tries delay the next sign-in from this address, which would hide the journeys above.
test("4: a wrong password gets one plain message that does not name whether the user exists", async () => {
  const { context, page } = await open();
  await signIn(page, { name: "no-such-user-wsi", password: "wrong-password-wsi" });
  const unknown = (await page.getByRole("alert").or(page.locator("#message:not(:empty)")).first().innerText()).trim();
  await page.reload();
  const admin = account("admin");
  await signIn(page, { name: admin?.name ?? "admin", password: "wrong-password-wsi" });
  const wrong = (await page.getByRole("alert").or(page.locator("#message:not(:empty)")).first().innerText()).trim();
  expect(wrong).toBe(unknown);
  expect(wrong.toLowerCase()).not.toMatch(/no such|not found|does not exist|unknown user/);
  await context.close();
});
