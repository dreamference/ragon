// Drives the shipped Account page (/account) and sign-in page (/login) in a real browser.
// Usage: node accounts_page_flows_driver.js <action>; one JSON object on the last line.
// Env: BASE, STATE (storage-state file), LOGIN_URL (pairing link), USER, PASSWORD, NEW_PASSWORD, KIND.
const { chromium } = require("playwright");
const env = process.env;
const text = (page, sel) => page.evaluate((s) => (document.querySelector(s) || {}).textContent || "", sel);
const visible = (page, sel) => page.evaluate((s) => { const e = document.querySelector(s); return !!e && !e.hidden && e.getClientRects().length > 0; }, sel);
(async () => {
  const browser = await chromium.launch();
  const action = process.argv[2];
  const fresh = action === "account-signin" || action === "account-must-change" || action === "login-must-change";
  const ctx = await browser.newContext(fresh ? {} : { storageState: env.STATE });
  const page = await ctx.newPage();
  const out = { net: [] };
  page.on("response", async (r) => { if (r.url().includes("/api/")) out.net.push(r.request().method() + " " + r.url().replace(env.BASE, "") + " " + r.status() + " " + (await r.text().catch(() => "")).replace(/"(id_token|access_token|refresh_token)":"[^"]*"/g, "\"$1\":\"...\"").slice(0, 200)); });
  if (fresh) await page.goto(env.LOGIN_URL);
  if (action === "account-signin" || action === "account-must-change") {
    await page.goto(env.BASE + "/account");
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    await page.press("#password", "Enter");
    if (action === "account-must-change") {
      // A person whose password was reset must be able to choose a new one right here.
      await page.waitForTimeout(1500);
      out.newPasswordOffered = await visible(page, "#new-password");
      out.status = await text(page, "#status");
      if (out.newPasswordOffered) {
        await page.fill("#new-password", env.NEW_PASSWORD);
        await page.press("#new-password", "Enter");
      }
    }
    if (action === "account-signin" || out.newPasswordOffered) {
      await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
    }
    await ctx.storageState({ path: env.STATE });
  } else if (action === "login-must-change") {
    await page.goto(env.BASE + "/signin");
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    await page.press("#password", "Enter");
    await page.waitForSelector("#new-password-row:not([hidden])", { timeout: 8000 });
    out.message = await text(page, "#message");
    await page.fill("#new-password", env.NEW_PASSWORD);
    await page.press("#new-password", "Enter");
    await page.waitForFunction(() => ["done", "device", "authorize"].some((n) => document.getElementById(n) && !document.getElementById(n).hidden) || (document.getElementById("message").textContent.trim() !== "" && document.getElementById("new-password").value === ""), null, { timeout: 8000 }).catch(() => {});
    out.sections = await page.evaluate(() => ["signin", "first", "device", "authorize", "done"].filter((n) => document.getElementById(n) && !document.getElementById(n).hidden));
    out.message = await text(page, "#message");
  } else {
    await page.goto(env.BASE + "/account");
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 8000 });
    if (action === "pair") {
      await page.selectOption("#pair-kind", env.KIND);
      await page.click("#pair-phone");
      await page.waitForFunction(() => /[A-Z0-9]{4,}/.test((document.querySelector("#pairing-code") || {}).textContent || ""), null, { timeout: 8000 });
      out.shown = (await text(page, "#pairing-code")).trim();
    } else if (action === "bindings") {
      out.rows = await page.$$eval("#bindings tr", (rs) => rs.map((r) => r.textContent.trim()));
    } else if (action === "unlink") {
      const row = page.locator("#bindings tr", { hasText: env.KIND });
      await row.locator("button").click();
      await page.waitForFunction(() => document.querySelectorAll("#bindings tr").length === 0, null, { timeout: 8000 });
    }
  }
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
