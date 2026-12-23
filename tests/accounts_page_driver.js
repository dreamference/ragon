// Drives the shipped Account page (/account) in a real browser. Usage: node accounts_page_driver.js <action>
// Env: BASE, STATE (storage-state file), USER, PASSWORD, NEW_PASSWORD, KEY_NAME, MACHINE (revoke-session).
// KIND and CHAT select the phone pairing and unlink target.
// Prints one JSON object on the last line.
const { chromium } = require("playwright");
const env = process.env;
const text = (page, sel) => page.evaluate((s) => (document.querySelector(s) || {}).textContent || "", sel);
(async () => {
  const browser = await chromium.launch();
  const action = process.argv[2];
  const ctx = await browser.newContext(action === "signin" ? {} : { storageState: env.STATE });
  const page = await ctx.newPage();
  const out = {};
  if (action === "signin") {
    // The browser's only way in: the password form on "/", which opens a device session (login.js
    // remember_device); then the Account page loads as that signed-in device.
    await page.goto(env.BASE + "/");
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    // The page stores the device session, then replaces itself with "/": let that navigation finish first.
    const landed = page.waitForNavigation({ timeout: 15000 });
    await page.press("#password", "Enter");
    await landed;
    await page.waitForLoadState("load");
    await page.waitForFunction(() => { try { return JSON.parse(localStorage.getItem("ragon.session")).device === true; } catch (e) { return false; } }, null, { timeout: 15000 });
    await page.goto(env.BASE + "/account");
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
    await ctx.storageState({ path: env.STATE });
  } else {
    await page.goto(env.BASE + "/account");
    if (action === "stored") {
      // Read what the page itself keeps; no page action.
    } else {
      await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
    }
    if (action === "mint-key") {
      await page.fill("#key-name", env.KEY_NAME);
      await page.press("#key-name", "Enter");
      await page.waitForSelector("#key-once:not([hidden])", { timeout: 8000 });
      out.key = (await text(page, "#key-value")).trim();
      out.snippet = await text(page, "#snippet-env");
    } else if (action === "usage") {
      await page.waitForSelector("#usage tr", { timeout: 8000 });
      out.rows = await page.evaluate(() => [...document.querySelectorAll("#usage tr")].map((r) => [...r.cells].map((c) => c.textContent)));
    } else if (action === "revoke-key") {
      const row = page.locator("#keys tr", { hasText: env.KEY_NAME });
      await row.locator("button").click();
      await page.waitForFunction((n) => ![...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), env.KEY_NAME, { timeout: 8000 });
    } else if (action === "revoke-session") {
      // The Revoke button of the one listed session whose machine is env.MACHINE.
      const row = page.locator("#sessions tr", { hasText: env.MACHINE });
      await row.locator("button").click();
      await page.waitForFunction((n) => ![...document.querySelectorAll("#sessions tr")].some((r) => r.textContent.includes(n)), env.MACHINE, { timeout: 8000 });
      out.listed = await page.evaluate(() => [...document.querySelectorAll("#sessions tr")].map((r) => r.textContent));
    } else if (action === "revoke-all") {
      await page.click("#revoke-all");
      await page.waitForSelector("#revoke-all-dialog:not([hidden])", { timeout: 8000 });
      out.confirmList = await page.evaluate(() => [...document.querySelectorAll("#revoke-all-list li")].map((l) => l.textContent));
      // Wait for the page's own DELETE of the account's sessions to be answered before anything else.
      const deleted = page.waitForResponse((r) => r.request().method() === "DELETE" && /\/account\/sessions\/?$/.test(new URL(r.url()).pathname), { timeout: 15000 });
      await page.click("#revoke-all-confirm");
      const answer = await deleted;
      if (!answer.ok()) throw new Error("revoke-all DELETE answered " + answer.status());
      out.deleteStatus = answer.status();
      await page.waitForSelector("#revoke-all-dialog", { state: "hidden", timeout: 8000 });
    } else if (action === "signout") {
      // A device session signs out through DELETE /access/session, then ends it in ragonDeviceSession (account.js).
      const deleted = page.waitForResponse((r) => r.request().method() === "DELETE" && new URL(r.url()).pathname.endsWith("/access/session"), { timeout: 15000 });
      await page.click("#signout");
      const answer = await deleted;
      out.signoutStatus = answer.status();
      await page.waitForFunction(() => localStorage.getItem("ragon.session") === null, null, { timeout: 8000 });
    } else if (action === "pair") {
      await page.selectOption("#pair-kind", env.KIND);
      const [answer] = await Promise.all([
        page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname.endsWith("/account/bindings"), { timeout: 8000 }),
        page.click("#pair-phone"),
      ]);
      if (!answer.ok()) throw new Error("create pairing answered " + answer.status());
      await page.waitForFunction(() => /\b[A-Z2-9]{6}$/.test(document.querySelector("#pairing-code").textContent.trim()), null, { timeout: 8000 });
      out.code = (await text(page, "#pairing-code")).trim().slice(-6);
    } else if (action === "unlink") {
      const row = page.locator("#bindings tr")
        .filter({ has: page.getByRole("cell", { name: env.KIND, exact: true }) })
        .filter({ has: page.getByRole("cell", { name: env.CHAT, exact: true }) });
      const [answer] = await Promise.all([
        page.waitForResponse((r) => r.request().method() === "DELETE" && /\/account\/bindings\/[^/]+$/.test(new URL(r.url()).pathname), { timeout: 8000 }),
        row.getByRole("button").click(),
      ]);
      if (!answer.ok()) throw new Error("unlink answered " + answer.status());
      await row.waitFor({ state: "detached", timeout: 8000 });
    } else if (action === "change-password") {
      await page.fill("#pw-current", env.PASSWORD);
      await page.fill("#pw-new", env.NEW_PASSWORD);
      await page.press("#pw-new", "Enter");
      await page.waitForFunction(() => document.querySelector("#pw-new").value === "", null, { timeout: 8000 });
      out.status = await text(page, "#status");
    } else if (action === "delete-account") {
      // The device session's cookie dies with the account, so the reloaded /account is refused: wait for the
      // page's own DELETE of the account, then for it to drop its stored token.
      const deleted = page.waitForResponse((r) => r.request().method() === "DELETE" && /\/account\/?$/.test(new URL(r.url()).pathname), { timeout: 15000 });
      await page.fill("#delete-confirm", env.USER);
      await page.press("#delete-confirm", "Enter");
      const answer = await deleted;
      if (!answer.ok()) throw new Error("account DELETE answered " + answer.status());
      out.deleteStatus = answer.status();
      await page.waitForFunction(() => localStorage.getItem("ragon.account.token") === null, null, { timeout: 8000 });
    }
  }
  out.stored = await page.evaluate(() => ({ token: localStorage.getItem("ragon.account.token"), refresh: localStorage.getItem("ragon.account.refresh"), session: localStorage.getItem("ragon.session") }));
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
