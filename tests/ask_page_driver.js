// A browser that a test keeps open on the Ask page of a real `ragon web`, told what to do line by line.
// Usage: node ask_page_driver.js   (NODE_PATH names Playwright)
// Reads {"do": "open"|"signin"|"ask", ...} per line and answers each with one JSON line.
const { chromium } = require("playwright");
const { createInterface } = require("readline");
(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext()).newPage();
  page.setDefaultTimeout(20000);
  // The welcome of a first visit may come at any moment and covers the page.
  const later = page.getByRole("button", { name: "Not now" }).first();
  await page.addLocatorHandler(later, () => later.click());
  const composer = () => page.locator(".composer textarea");
  const look = async () => ({
    composer: await composer().isVisible().catch(() => false),
    form: await page.locator("#password").isVisible().catch(() => false),
    message: await page.evaluate(() => (document.getElementById("message") || {}).textContent || "").catch(() => ""),
    answers: await page.locator(".item.agent").allInnerTexts().catch(() => []),
    text: await page.evaluate(() => document.body.innerText).catch(() => ""),
  });
  const ready = () => page.waitForSelector(".composer textarea, #password, [data-i18n='access.locked.noAccount']", { state: "visible" }).catch(() => {});
  const steps = {
    open: async ({ url }) => {
      const answer = await page.goto(url);
      await ready();
      return { status: answer && answer.status() };
    },
    signin: async ({ user, password }) => {
      await page.fill("#username", user);
      await page.fill("#password", password);
      await page.press("#password", "Enter");
      await page.waitForFunction(() => document.querySelector(".composer textarea") || (document.getElementById("message") || {}).textContent);
      return {};
    },
    ask: async ({ text, answers }) => {
      await composer().waitFor({ state: "visible" });
      await composer().fill(text);
      await page.locator(".composer button.send").click();
      await page.waitForFunction((n) => document.querySelectorAll(".item.agent").length >= n, answers).catch(() => {});
      return {};
    },
  };
  for await (const line of createInterface({ input: process.stdin })) {
    const step = JSON.parse(line);
    let out;
    try {
      out = await steps[step.do](step);
    } catch (e) {
      out = { failed: String(e.message).split("\n")[0].slice(0, 200) };
    }
    console.log(JSON.stringify({ ...out, ...(await look()) }));
  }
  await browser.close();
})();
