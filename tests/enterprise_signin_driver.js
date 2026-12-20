// Drives the shipped /signin page through a real company provider (Keycloak) in a real browser.
// Usage: node enterprise_signin_driver.js <action>
// Env: BASE (the web origin), KEYCLOAK_USER, KEYCLOAK_PASSWORD,
//   action "company": NAME (first sign-in only: the username to choose)
//   action "link": BEARER (an access token) and LOCAL_PASSWORD; the page's own origin starts the link,
//     as the signed-in person's browser would, and the person signs in again at the provider
//   SIGNIN_JS (optional): a file served instead of /signin.js, to try a faulty page.
// Prints one JSON object on the last line.
const { chromium } = require("playwright");
const fs = require("fs");
const env = process.env;
const SECTIONS = ["signin", "first", "device", "authorize", "done"];
const visible = (page) =>
  page.evaluate((all) => all.filter((n) => document.getElementById(n) && !document.getElementById(n).hidden), SECTIONS);
const text = (page, sel) => page.evaluate((s) => (document.querySelector(s) || {}).textContent || "", sel);
(async () => {
  const browser = await chromium.launch();
  const action = process.argv[2];
  const ctx = await browser.newContext({ ignoreHTTPSErrors: true }); // the run's own CA signs the provider
  const page = await ctx.newPage();
  const out = { net: [] };
  page.on("response", (r) => {
    if (r.url().startsWith(env.BASE + "/auth/enterprise/")) out.net.push(r.request().method() + " " + r.url().replace(env.BASE, "").split("?")[0] + " " + r.status());
  });
  if (env.SIGNIN_JS) {
    await page.route("**/signin.js", (route) => route.fulfill({ status: 200, contentType: "text/javascript", body: fs.readFileSync(env.SIGNIN_JS, "utf8") }));
  }
  const atProvider = async () => {
    // Keycloak sometimes drops the first submit of a freshly started container: the form comes back
    // empty with its error. One more try is made, and counted in `out.providerTries`.
    out.providerTries = 0;
    for (;;) {
      out.providerTries += 1;
      await page.waitForSelector("#username", { timeout: 20000 });
      await page.fill("#username", env.KEYCLOAK_USER);
      await page.fill("#password", env.KEYCLOAK_PASSWORD);
      await page.click("#kc-login");
      try {
        await page.waitForURL(env.BASE + "/**", { timeout: out.providerTries < 2 ? 8000 : 20000 });
        return;
      } catch (e) {
        const why = await page.evaluate(() => document.body.innerText.slice(0, 400));
        if (out.providerTries >= 2) throw new Error("the provider did not send the browser back: " + why.replace(/\s+/g, " "));
      }
    }
  };
  const settled = () =>
    page.waitForFunction(
      (all) => all.some((n) => document.getElementById(n) && !document.getElementById(n).hidden && n !== "signin") ||
        (document.getElementById("message") && document.getElementById("message").textContent.trim() !== ""),
      SECTIONS,
      { timeout: 15000 },
    );
  if (action === "company") {
    await page.goto(env.BASE + "/signin");
    await page.waitForSelector("#do-company", { state: "visible", timeout: 10000 });
    await page.click("#do-company");
    // The page must send the browser to the provider; one that stays says what it shows instead.
    const left = await page.waitForURL((u) => !u.href.startsWith(env.BASE), { timeout: 10000 }).then(() => true, () => false);
    if (!left) {
      out.stayed = true;
      out.message = (await text(page, "#message")).trim();
      out.visible = await visible(page);
      await browser.close();
      console.log(JSON.stringify(out));
      return;
    }
    await atProvider();
    await settled().catch(() => {});
    out.afterProvider = await visible(page);
    if (env.NAME && out.afterProvider.includes("first")) {
      out.suggested = await page.inputValue("#first-name");
      out.firstIntro = (await text(page, "#first-intro")).trim();
      await page.fill("#first-name", env.NAME);
      await page.click("#do-first");
      await page.waitForFunction(() => !document.getElementById("done").hidden || document.getElementById("message").textContent.trim() !== "", null, { timeout: 15000 }).catch(() => {});
    }
  } else if (action === "link") {
    await page.goto(env.BASE + "/signin");
    out.started = await page.evaluate(async (env) => {
      const r = await fetch("/auth/enterprise/start", {
        method: "POST",
        headers: { "Content-Type": "application/json", Authorization: "Bearer " + env.BEARER },
        body: JSON.stringify({ purpose: "link", password: env.LOCAL_PASSWORD }),
      });
      return { status: r.status, body: await r.json() };
    }, { BEARER: env.BEARER, LOCAL_PASSWORD: env.LOCAL_PASSWORD });
    const target = out.started.body.authorization_url;
    out.started = { status: out.started.status }; // the address carries the transaction: not reported
    await page.goto(target);
    await atProvider();
    out.heading = (await text(page, "h1")).trim();
    out.body = (await text(page, "p")).trim();
  }
  out.url = page.url().split("?")[0];
  out.visible = out.heading ? [] : await visible(page);
  out.message = out.heading ? "" : (await text(page, "#message")).trim();
  out.storage = await page.evaluate(() => Object.fromEntries(Object.keys(localStorage).map((k) => [k, localStorage.getItem(k)])));
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
