// Drives the shipped Account page (/account) in a real browser. Usage: node accounts_page_driver.js <action>
// Env: BASE, STATE (storage-state file), LOGIN_URL (pairing link, signin only), USER, PASSWORD, NEW_PASSWORD, KEY_NAME.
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
    await page.goto(env.LOGIN_URL);
    await page.goto(env.BASE + "/account");
    // Sign in through the web server's own account route (the sign-in form itself is not under test
    // here), then let the page load as a signed-in person.
    const set = await page.evaluate(async ([user, password]) => {
      const r = await fetch("/ragon/v1/account/token", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ grant_type: "password", client_id: "ragon-web", username: user, password }),
      });
      return r.ok ? r.json() : { status: r.status };
    }, [env.USER, env.PASSWORD]);
    if (!set.access_token) throw new Error("sign-in refused: " + JSON.stringify(set));
    await page.evaluate((s) => {
      localStorage.setItem("ragon.account.token", s.access_token);
      if (s.refresh_token) localStorage.setItem("ragon.account.refresh", s.refresh_token);
    }, set);
    await page.reload();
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
    } else if (action === "revoke-key") {
      const row = page.locator("#keys tr", { hasText: env.KEY_NAME });
      await row.locator("button").click();
      await page.waitForFunction((n) => ![...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), env.KEY_NAME, { timeout: 8000 });
    } else if (action === "signout") {
      await page.click("#signout");
      await page.waitForSelector("#signin:not([hidden])", { timeout: 8000 });
    } else if (action === "change-password") {
      await page.fill("#pw-current", env.PASSWORD);
      await page.fill("#pw-new", env.NEW_PASSWORD);
      await page.press("#pw-new", "Enter");
      await page.waitForFunction(() => document.querySelector("#pw-new").value === "", null, { timeout: 8000 });
      out.status = await text(page, "#status");
    } else if (action === "delete-account") {
      await page.fill("#delete-confirm", env.USER);
      await page.press("#delete-confirm", "Enter");
      await page.waitForSelector("#signin:not([hidden])", { timeout: 8000 });
    }
  }
  out.stored = await page.evaluate(() => ({ token: localStorage.getItem("ragon.account.token"), refresh: localStorage.getItem("ragon.account.refresh") }));
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
