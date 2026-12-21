// Drives the shipped public pages /signin, /device and /oauth/authorize in a real browser.
// Usage: node signin_page_driver.js <action>
// Env: BASE, USER, PASSWORD, USER_CODE (device), AUTH_URL (authorize: full /oauth/authorize?... URL),
// REDIRECT_PREFIX (authorize: the redirect URI prefix the browser is sent to).
// Prints one JSON object on the last line.
const { chromium } = require("playwright");
const env = process.env;
const visible = (page) =>
  page.evaluate(() => ["signin", "first", "device", "authorize", "done"].filter((n) => document.getElementById(n) && !document.getElementById(n).hidden));
const text = (page, sel) => page.evaluate((s) => (document.querySelector(s) || {}).textContent || "", sel);
(async () => {
  const browser = await chromium.launch();
  const action = process.argv[2];
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  const out = { net: [] };
  page.on("response", async (r) => { if (r.url().includes("/api/")) out.net.push(r.request().method() + " " + r.url().replace(env.BASE, "") + " " + r.status() + " " + (await r.text().catch(() => "")).replace(/"(id_token|access_token|refresh_token)":"[^"]*"/g, "\"$1\":\"...\"").slice(0, 300)); });
  // The session hand-over the page makes once signed in: its status, and whether it carried the very refresh
  // token the page stored (no token value is printed).
  page.on("request", (q) => { if (q.method() === "POST" && new URL(q.url()).pathname === "/api/admin/v1/access/session") { try { out.attachSent = q.postDataJSON().refresh_token || ""; } catch (e) { out.attachSent = ""; } } });
  page.on("response", (r) => { if (r.request().method() === "POST" && new URL(r.url()).pathname === "/api/admin/v1/access/session") out.attachStatus = r.status(); });
  const form = async (create) => {
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    if (create) await page.click("#do-create");
    else await page.press("#password", "Enter");
    await page.waitForFunction(
      () => ["done", "device", "authorize"].some((n) => document.getElementById(n) && !document.getElementById(n).hidden) || document.getElementById("message").textContent.trim() !== "",
      null,
      { timeout: 10000 },
    );
  };
  if (action === "signin" || action === "create") {
    await page.goto(env.BASE + "/signin");
    await form(action === "create");
  } else if (action === "device-approve" || action === "device-deny") {
    await page.goto(env.BASE + "/device?user_code=" + encodeURIComponent(env.USER_CODE));
    await form(false);
    out.afterSignin = await visible(page);
    if (action === "device-approve") {
      await page.press("#user-code", "Enter"); // first press checks the request
      await page.waitForFunction(() => document.getElementById("request-info").textContent.trim() !== "" || document.getElementById("message").textContent.trim() !== "", null, { timeout: 8000 });
      out.requestInfo = await text(page, "#request-info");
      await page.press("#user-code", "Enter"); // second press approves
    } else {
      await page.click("#do-deny");
    }
    await page.waitForFunction(() => document.getElementById("message").textContent.trim() !== "", null, { timeout: 8000 });
    out.message = (await text(page, "#message")).trim();
  } else if (action === "authorize") {
    await page.route(env.REDIRECT_PREFIX + "**", (route) => route.fulfill({ status: 200, body: "callback" }));
    await page.goto(env.AUTH_URL);
    await form(false);
    out.afterSignin = await visible(page);
    await Promise.all([page.waitForURL(env.REDIRECT_PREFIX + "**", { timeout: 10000 }), page.click("#do-allow")]);
    out.landed = page.url();
  }
  out.visible = await visible(page);
  out.message = out.message || (await text(page, "#message")).trim();
  out.storage = await page.evaluate(() => Object.fromEntries(Object.keys(localStorage).map((k) => [k, localStorage.getItem(k)])));
  const stored = out.storage["ragon.session"] ? JSON.parse(out.storage["ragon.session"]).refresh_token : null;
  out.attach = { posted: out.attachStatus !== undefined, status: out.attachStatus || 0, carriesStoredRefresh: Boolean(stored) && out.attachSent === stored };
  delete out.attachSent;
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
