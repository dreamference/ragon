// Drives the shipped Account page (/account) in a real browser: sessions and phone bindings.
// Usage: node account_sessions_bindings_driver.js <action>
// Env: BASE, LOGIN_URL, STATE (storage-state file), USER, PASSWORD, KIND, OTHER_MACHINE. Prints one JSON object on the last line.
const { chromium } = require("playwright");
const env = process.env;
const text = (page, sel) => page.evaluate((s) => (document.querySelector(s) || {}).textContent || "", sel);
const rows = (page, sel) => page.evaluate((s) => [...document.querySelectorAll(s + " tr")].map((r) => r.textContent.trim()), sel);
(async () => {
  const browser = await chromium.launch();
  const action = process.argv[2];
  const ctx = await browser.newContext(action === "signin" ? {} : { storageState: env.STATE });
  const page = await ctx.newPage();
  const out = {};
  if (action === "signin") {
    // The web server's own door first (the link `ragon web open` prints), then the page's own form.
    await page.goto(env.LOGIN_URL);
    await page.goto(env.BASE + "/account");
    await page.waitForSelector("#signed-in:not([hidden]), #signin:not([hidden])", { timeout: 8000 });
    if (await page.locator("#signin:not([hidden])").count()) {
      await page.fill("#username", env.USER);
      await page.fill("#password", env.PASSWORD);
      await page.press("#password", "Enter");
    }
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
    await ctx.storageState({ path: env.STATE });
  } else {
    await page.goto(env.BASE + "/account");
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
  }
  if (action === "sessions") {
    await page.waitForFunction(() => document.querySelectorAll("#sessions tr").length >= 2, null, { timeout: 8000 });
    out.sessions = await rows(page, "#sessions");
  } else if (action === "revoke-other-session") {
    await page.waitForFunction(() => document.querySelectorAll("#sessions tr").length >= 2, null, { timeout: 8000 });
    const other = page.locator("#sessions tr", { hasText: env.OTHER_MACHINE });
    await other.locator("button").click();
    await page.waitForFunction((m) => ![...document.querySelectorAll("#sessions tr")].some((r) => r.textContent.includes(m)), env.OTHER_MACHINE, { timeout: 8000 });
    out.sessions = await rows(page, "#sessions");
    out.signedIn = await page.evaluate(() => !document.querySelector("#signed-in").hidden);
  } else if (action === "revoke-all") {
    await page.waitForFunction(() => document.querySelectorAll("#sessions tr").length >= 2, null, { timeout: 8000 });
    await page.click("#revoke-all");
    out.summary = await text(page, "#revoke-all-summary");
    await page.click("#revoke-all-confirm");
    // Every session is gone, including this browser's own: the next refresh of the page lands on sign-in.
    await page.waitForTimeout(1500);
    await page.reload();
    await page.waitForSelector("#signin:not([hidden])", { timeout: 8000 });
  } else if (action === "pair") {
    await page.selectOption("#pair-kind", env.KIND);
    await page.click("#pair-phone");
    await page.waitForFunction(() => /\b[A-Za-z0-9]{6}\b/.test(document.querySelector("#pairing-code").textContent), null, { timeout: 8000 });
    out.shown = (await text(page, "#pairing-code")).trim();
  } else if (action === "bindings") {
    await page.waitForFunction(() => document.querySelectorAll("#bindings tr").length >= 1, null, { timeout: 8000 });
    out.bindings = await rows(page, "#bindings");
  } else if (action === "unlink") {
    await page.waitForFunction(() => document.querySelectorAll("#bindings tr").length >= 1, null, { timeout: 8000 });
    await page.locator("#bindings tr", { hasText: env.KIND }).locator("button").click();
    await page.waitForFunction(() => document.querySelectorAll("#bindings tr").length === 0, null, { timeout: 8000 });
  }
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
