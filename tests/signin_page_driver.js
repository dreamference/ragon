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
  } else if (action === "device-company") {
    // The terminal's code page, opened by a person who has only the company account.
    await page.goto(env.BASE + "/device?user_code=" + encodeURIComponent(env.USER_CODE));
    await page.waitForSelector("#do-company", { state: "visible", timeout: 10000 });
    await page.click("#do-company");
    await page.waitForSelector("#first-name", { state: "visible", timeout: 15000 });
    await page.fill("#first-name", env.FIRST_NAME);
    await page.click("#do-first");
    await page.waitForSelector("#user-code", { state: "visible", timeout: 15000 });
    out.code = await page.inputValue("#user-code");
    await page.press("#user-code", "Enter"); // first press checks the request
    await page.waitForFunction(() => document.getElementById("request-info").textContent.trim() !== "", null, { timeout: 8000 });
    out.requestInfo = await text(page, "#request-info");
    await page.press("#user-code", "Enter"); // second press approves
    await page.waitForFunction(() => document.getElementById("message").textContent.trim() !== "", null, { timeout: 8000 });
    out.message = (await text(page, "#message")).trim();
  } else if (action === "company" || action === "link") {
    // The browser goes straight to the provider (a real HTTP server of the test, set as the
    // authorization endpoint) and is sent back to the web callback by it; nothing is intercepted.
    out.idp = "";
    page.on("request", (r) => { if (r.url().startsWith(env.IDP_STUB)) out.idp = new URL(r.url()).pathname + new URL(r.url()).search; });
    await page.goto(env.BASE + "/signin");
    if (action === "link") {
      // A signed-in client (its bearer) asks the page's own origin to start linking, then the browser
      // goes to the provider and back; the web callback page tells how it ended.
      const started = await page.evaluate(async ([bearer, password]) => {
        const r = await fetch("/auth/enterprise/start", {
          method: "POST",
          headers: { "Content-Type": "application/json", Authorization: "Bearer " + bearer },
          body: JSON.stringify({ purpose: "link", password }),
        });
        return { status: r.status, body: await r.json() };
      }, [env.BEARER, env.PASSWORD]);
      out.started = started.status;
      out.error = started.body.error || "";
      if (started.body.authorization_url) {
        await page.goto(started.body.authorization_url);
        out.title = (await text(page, "h1")).trim();
        out.page = (await text(page, "body")).trim().slice(0, 300);
      }
    } else {
      await page.waitForFunction(() => { const b = document.getElementById("company-box"); return b && !b.hidden; }, null, { timeout: 10000 });
      await page.click("#do-company");
      await page.waitForFunction(
        () => ["first", "done"].some((n) => document.getElementById(n) && !document.getElementById(n).hidden) || document.getElementById("message").textContent.trim() !== "",
        null,
        { timeout: 15000 },
      );
      out.afterCompany = await visible(page);
      if (out.afterCompany.includes("first")) {
        out.intro = (await text(page, "#first-intro")).trim();
        await page.fill("#first-name", env.FIRST_NAME);
        await page.click("#do-first");
        await page.waitForFunction(
          () => (document.getElementById("done") && !document.getElementById("done").hidden) || document.getElementById("message").textContent.trim() !== "",
          null,
          { timeout: 15000 },
        );
      }
    }
  } else if (action === "front") {
    // The web page's own address: locked, signed in with the company button on it, then opened.
    const front = () => page.waitForResponse((r) => r.request().isNavigationRequest() && r.url() === env.BASE + "/", { timeout: 15000 });
    out.locked = (await page.goto(env.BASE + "/")).status();
    await page.waitForSelector("#do-company", { state: "visible", timeout: 10000 });
    const opened = front().then((r) => r.status(), () => 0);
    await page.click("#do-company");
    const said = page.waitForFunction(() => {
      const first = document.getElementById("first"), message = document.getElementById("message");
      return (first && !first.hidden) || (message && message.textContent.trim() !== "");
    }, null, { timeout: 15000 }).then(() => null, () => null);
    out.opened = await Promise.race([opened, said]);
    // The answer arrives before the browser shows it: go on once the locked page is gone.
    if (out.opened === 200) await page.waitForFunction(() => document.readyState !== "loading" && !document.getElementById("signin-form"), null, { timeout: 15000 });
    if (out.opened === null && (await visible(page)).includes("first")) {
      await page.fill("#first-name", env.FIRST_NAME);
      await page.click("#do-first");
      await page.waitForFunction(() => document.getElementById("message").textContent.trim() !== "", null, { timeout: 15000 });
    }
    out.message = (await text(page, "#message")).trim();
    out.storage = await page.evaluate(() => Object.fromEntries(Object.keys(localStorage).map((k) => [k, localStorage.getItem(k)])));
    out.devices = (await ctx.cookies()).filter((c) => c.name.startsWith("ragon_browser_device")).map((c) => c.value);
    out.again = (await page.goto(env.BASE + "/")).status();
    await browser.close();
    console.log(JSON.stringify(out));
    return;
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
