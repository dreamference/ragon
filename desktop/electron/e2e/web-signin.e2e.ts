// The web page's one way in, driven in a real headless browser (owner rulings 2026-12-20, the list in
// scratch web-signin-test-list.md): username and password of a Ragon account, nothing else. 0.9.10.1
// shipped a page that could not sign an account in and no test saw it; this is the test that would have.
//
// Two ways to run it, both with a mode-700 folder holding the TEST accounts' credentials in files, never
// in arguments or the environment, never printed:
//   - against throwaway nodes the harness (`scripts/web_signin_browser_run.py`, run by the release build) starts
//     on loopback ports, each with its own HOME, a real accounts service and the built `ragon` as its agent;
//   - against a spare real node (`scripts/web_signin_release_check.py`, the release check): sign in through
//     the page and see Admin.
// Environment:
//   RAGON_WEB_SIGNIN_URL      the page (https://<node name>:3100/ or http://127.0.0.1:<port>/)
//   RAGON_WEB_SIGNIN_DIR      folder with `admin-user`, `admin-pass`, `user-user`, `user-pass` (user-* optional)
//   RAGON_WEB_SIGNIN_FIXTURE_COMMAND  private fixture runner capability for the account lifecycle journeys
//   RAGON_WEB_SIGNIN_ENGINE   chromium (default), firefox or webkit: the release gate runs all three (ruling D4)
//   RAGON_WEB_SIGNIN_VIEWPORT "phone" runs the same journeys at a phone-size viewport (390x844, touch)
//   RAGON_WEB_SIGNIN_PENDING  while the feature has not landed: the row id; every test then must FAIL (strict,
//                             `test.fail`), so the mark turns red the day the tests start passing and is removed
//                             from the run command in the same change.
// Not set: the file is skipped, as the release gate's E7 is; the unit suite never runs it.
import { execFileSync } from "node:child_process";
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

function account(kind: "admin" | "user" | "reset" | "removed" | "demoted"): { name: string; password: string } | null {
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
// The signed-in page once the node's agent answers: one Mode button (its menu has Ask and Work) and, for an
// admin, an Admin button beside it.
const mode = (page: Page) => page.getByRole("button", { name: "Mode", exact: true });
const adminButton = (page: Page) => page.getByRole("button", { name: "Admin", exact: true });
const nameField = (page: Page) => page.getByLabel(/^(user ?name|name)$/i);
const passwordField = (page: Page) => page.getByLabel(/^password$/i);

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

/** The page of a signed-in person is open; a first visit's welcome is put away. */
async function opened(page: Page): Promise<void> {
  await page.addLocatorHandler(page.getByRole("dialog", { name: /^welcome/i }), (dialog) => dialog.getByRole("button", { name: /^not now$/i }).click());
  await expect(mode(page)).toBeAttached({ timeout: 60_000 });
}

/** Ask and Work are both offered, and Work opens. */
async function worksInAskAndWork(page: Page): Promise<void> {
  await opened(page);
  // At phone size the chats and the Mode button are in the drawer.
  if (phone) await page.locator(".menu-toggle").click();
  await mode(page).click();
  const menu = page.getByRole("menu", { name: "Mode" });
  await expect(menu.getByRole("menuitemradio", { name: /^ask/i })).toBeVisible();
  await menu.getByRole("menuitemradio", { name: /^work/i }).click();
  await expect(mode(page)).toHaveText(/work/i);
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
  await worksInAskAndWork(page);
  await context.close();
});

// The menu names the account the node's agent is signed in to, which a throwaway node has not: it runs on
// the release check's real node (RAGON_WEB_SIGNIN_NAME_CHIP=1). Test 5 reads the name on the Account page.
test("2b: the account menu shows the signed-in name and offers Sign out", async () => {
  test.skip(!process.env.RAGON_WEB_SIGNIN_NAME_CHIP, "needs a node whose agent is signed in");
  const who = account("admin");
  const { context, page } = await open();
  await signIn(page, who!);
  await opened(page);
  const face = page.locator(".avatar-button");
  // At phone size the rail with the account's face is in the drawer.
  if (!(await face.isVisible())) await page.locator(".menu-toggle").click();
  await face.click();
  const menu = page.locator(".avatar-menu");
  await expect(menu).toContainText(who!.name, { timeout: 30_000 });
  await expect(menu.getByRole("menuitem", { name: /^log out$/i })).toBeVisible();
  await context.close();
});

test("3: an admin sees Admin; a user does not and is refused its API", async () => {
  const admin = account("admin");
  test.skip(!admin, "no admin-user and admin-pass in the folder");
  const first = await open();
  await signIn(first.page, admin!);
  await opened(first.page);
  await expect(adminButton(first.page)).toBeAttached();
  await first.context.close();
  const user = account("user");
  // A node serves one account, so a user-role account is signed in on a node of its own (userUrl).
  if (user && userUrl) {
    const second = await open(loginAt(userUrl));
    await signIn(second.page, user);
    await expect(nameField(second.page)).toHaveCount(0, { timeout: 30_000 });
    await expect(second.page.getByRole("heading", { name: /^sign in$/i })).toHaveCount(0);
    await opened(second.page);
    await expect(adminButton(second.page)).toHaveCount(0);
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
  await opened(page);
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
  await opened(page);
  const old = await context.cookies();
  // Sign out from the Account page (the menu needs a signed-in agent, see 2b).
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
  const answer = await replay.request.get(new URL("/", url).toString());
  expect([401, 403, 404]).toContain(answer.status());
  await replay.close();
  await context.close();
});

test("5: a user-role account signs in, has Ask and Work, and signs out", async () => {
  const who = account("user");
  test.skip(!who || !userUrl, "needs the harness's node of a user-role account");
  const { context, page } = await open(loginAt(userUrl));
  await signIn(page, who!);
  await worksInAskAndWork(page);
  await page.goto(new URL("/account", userUrl).toString());
  await expect(page.getByText(who!.name).first()).toBeVisible();
  await page.getByRole("button", { name: /sign out/i }).click();
  await page.waitForLoadState("networkidle");
  await page.goto(loginAt(userUrl));
  await expect(nameField(page)).toBeVisible({ timeout: 30_000 });
  await context.close();
});

test("6: a right password of an account this node does not serve opens nothing", async () => {
  const who = account("user");
  test.skip(!who || !userUrl, "needs the harness's user-role account");
  const { context, page } = await open();
  await signIn(page, who!);
  await expect(page.getByRole("alert").or(page.locator("#message:not(:empty)")).first()).toBeVisible({ timeout: 30_000 });
  await expect(nameField(page)).toBeVisible();
  expect(await page.evaluate(() => localStorage.getItem("ragon.session"))).toBeNull();
  await expect(mode(page)).toHaveCount(0);
  const refused = await context.request.get(url);
  expect([401, 403, 404]).toContain(refused.status());
  await context.close();
});

function fixture(kind: "reset" | "removed" | "demoted") {
  const who = account(kind);
  const base = read(`${kind}-url`);
  if (!who || !base) throw new Error(`Missing disposable ${kind} account or node`);
  return { who, base };
}

async function adminNodesStatus(page: Page): Promise<number> {
  return page.evaluate(async () => {
    const device = (window as Window & {
      ragonDeviceSession?: { access(): Promise<string | null> };
    }).ragonDeviceSession;
    const token = await device?.access();
    if (!token) throw new Error("Missing browser account session");
    return (await fetch("/api/admin/v1/nodes", {
      headers: { Authorization: `Bearer ${token}` },
    })).status;
  });
}

// The release runner supplies this capability only for accounts and routers it created.
// The spare-node release check has no lifecycle fixtures and collects its original journeys.
const fixtureCommand = process.env.RAGON_WEB_SIGNIN_FIXTURE_COMMAND;
if (fixtureCommand) {
  const changeFixture = (action: "remove" | "demote") => {
    const [python, ...args]: string[] = JSON.parse(fixtureCommand);
    execFileSync(python, [...args, action], { cwd: dir, timeout: 10_000 });
  };

  test("account: reset — a one-time password requires replacement and cannot be reused", async () => {
    const { who, base } = fixture("reset");
    const replacement = read("reset-new-pass");
    if (!replacement) throw new Error("Missing disposable replacement password");
    const first = await open(loginAt(base));
    try {
      await signIn(first.page, who);
      const newPassword = first.page.getByLabel(/^new password/i);
      await expect(newPassword).toBeVisible();
      await expect(mode(first.page)).toHaveCount(0);
      await newPassword.fill(replacement);
      await first.page.getByRole("button", { name: /^sign in$/i }).click();
      await opened(first.page);
    } finally {
      await first.context.close();
    }

    const fresh = await open(loginAt(base));
    try {
      await signIn(fresh.page, { name: who.name, password: replacement });
      await opened(fresh.page);
    } finally {
      await fresh.context.close();
    }

    const used = await open(loginAt(base));
    try {
      await signIn(used.page, who);
      await expect(used.page.locator("#message")).toHaveText(/sign in failed/i);
      await expect(mode(used.page)).toHaveCount(0);
    } finally {
      await used.context.close();
    }
  });

  test("account: removed — removal ends the signed-in browser session", async () => {
    const { who, base } = fixture("removed");
    const { context, page } = await open(loginAt(base));
    try {
      await signIn(page, who);
      await opened(page);
      changeFixture("remove");
      const next = await page.goto(base);
      expect(next?.status()).toBe(401);
      await expect(nameField(page)).toBeVisible();
      await expect(mode(page)).toHaveCount(0);
      await page.goto(loginAt(base));
      await signIn(page, who);
      await expect(page.locator("#message")).toHaveText(/sign in failed/i);
    } finally {
      await context.close();
    }
  });

  test("account: demoted — an open session loses Admin and keeps Ask", async () => {
    const { who, base } = fixture("demoted");
    const { context, page } = await open(loginAt(base));
    try {
      await signIn(page, who);
      await opened(page);
      await expect(adminButton(page)).toBeAttached();
      expect(await adminNodesStatus(page)).toBe(200);
      changeFixture("demote");
      expect(await adminNodesStatus(page)).toBe(404);
      // The signed-in UI reads the role again on its regular 30-second account refresh.
      await expect(adminButton(page)).toHaveCount(0, { timeout: 40_000 });
      await expect(mode(page)).toBeAttached();
    } finally {
      await context.close();
    }
  });
}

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
