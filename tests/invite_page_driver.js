// Opens the page of an invite or reset link in a real browser, sets a password and signs in with it.
// Usage: node invite_page_driver.js <set|code|look|second>
// Env: BASE, LINK, PASSWORD, NAME (an invite), CODE (the short code), LOCALE, BROWSER_ARGS (a JSON list),
// REPLY (what the server answers to `open` instead of its own words).
// `second`: the link SECOND is opened in the same tab while the first HOLD (open or redeem) is unanswered.
// Prints one JSON object on the last line.
const { chromium } = require("playwright");
const env = process.env;
(async () => {
  const action = process.argv[2];
  const browser = await chromium.launch({ args: JSON.parse(env.BROWSER_ARGS || "[]") });
  const context = await browser.newContext({ locale: env.LOCALE || "en-US" });
  const page = await context.newPage();
  const out = { asked: [], referrers: [], signedIn: false };
  page.on("request", (request) => {
    out.asked.push(request.url().split("#")[0]); // a fragment is never sent
    // The page's own requests name no address they came from.
    out.referrers.push(request.headers().referer || "");
  });
  const message = () => page.evaluate(() => (document.getElementById("message") || {}).textContent || "");
  const settled = () => page.waitForFunction(() => {
    const shown = (id) => document.getElementById(id) && !document.getElementById(id).hidden;
    return shown("set") || shown("done") || (document.getElementById("message") || {}).textContent;
  }, null, { timeout: 15000 });
  if (env.REPLY) await page.route("**/api/auth/invite/open", (route) => route.fulfill({ contentType: "application/json", body: env.REPLY }));
  let release, held;
  const isHeld = new Promise((resolve) => { held = resolve; });
  if (action === "second") {
    const released = new Promise((resolve) => { release = resolve; });
    let first = true;
    await page.route(`**/api/auth/invite/${env.HOLD}`, async (route) => {
      if (!first) return route.continue();
      first = false;
      held();
      await released;
      await route.continue();
    });
  }
  const fill = async () => {
    await page.fill("#password", env.PASSWORD);
    await page.fill("#repeat", env.PASSWORD);
    await page.press("#repeat", "Enter");
  };
  out.status = (await page.goto(env.LINK)).status();
  out.lang = await page.evaluate(() => document.documentElement.lang);
  if (action === "code") {
    await page.fill("#code", env.CODE);
    await page.press("#code", "Enter");
  }
  if (action === "second") {
    if (env.HOLD === "redeem") {
      await settled();
      await fill();
    }
    await isHeld;
    const opened = page.waitForResponse("**/api/auth/invite/open", { timeout: 3000 }).catch(() => null);
    await page.evaluate((fragment) => { location.hash = fragment; }, new URL(env.SECOND).hash);
    await opened; // the second link's answer comes first
    const late = page.waitForResponse(`**/api/auth/invite/${env.HOLD}`, { timeout: 5000 });
    release();
    await (await late).finished();
    await page.waitForTimeout(300); // the page has read the late answer
    out.kept = await page.evaluate(() => document.getElementById("password").value);
  }
  if (out.status === 200) await settled();
  out.address = page.url();
  out.form = await page.evaluate(() => ["name", "password", "repeat"].filter((id) => {
    const field = document.getElementById(id);
    return field && field.checkVisibility();
  }));
  if (action === "second" && out.form.length) {
    await fill();
    await page.waitForSelector("#done", { state: "visible", timeout: 15000 });
    out.message = await message();
  } else if (action !== "look" && out.form.length) {
    if (env.NAME) await page.fill("#name", env.NAME);
    await fill();
    await page.waitForSelector("#done", { state: "visible", timeout: 15000 });
    out.message = await message();
    await page.click("#sign-in");
    await page.waitForSelector("#username", { state: "visible", timeout: 15000 });
    await page.fill("#username", env.NAME || "ana");
    await page.fill("#password", env.PASSWORD);
    await page.press("#password", "Enter");
    await page.waitForSelector("#done", { state: "visible", timeout: 15000 });
    out.signedIn = await page.evaluate(() => Boolean(localStorage.getItem("ragon.session")));
  } else {
    out.message = await message();
    out.text = await page.evaluate(() => document.body.innerText);
  }
  await browser.close();
  console.log(JSON.stringify(out));
})().catch((error) => { console.error(String((error && error.stack) || error)); process.exit(1); });
