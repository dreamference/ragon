// Drives the shipped Admin Storage page in a real browser. Usage: node admin_storage_driver.js
// Env: BASE, USER, PASSWORD. Signs in, reads the page, clears the caches and then the rotated logs,
// each through its confirmation dialog, and prints one JSON object with the three readings.
const { chromium } = require("playwright");
const env = process.env;
(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext()).newPage();
  page.setDefaultTimeout(30000);
  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;
  await page.waitForLoadState("load");
  await page.goto(env.BASE + "/?admin=storage");
  const rows = () => page.evaluate(() => Object.fromEntries([...document.querySelectorAll(".admin-storage tbody tr")]
    .map((row) => [row.querySelector("th").textContent, row.querySelector("td").textContent])));
  const out = {};
  try {
    await page.waitForSelector(".admin-storage tbody tr");
    out.before = await rows();
    const clean = async (label, changed) => {
      await page.getByRole("button", { name: label, exact: true }).click();
      await page.locator(".dialog-buttons button.primary").click();
      // The node asks for the password before it cleans, unless it was just given; nothing has run yet.
      const password = page.locator("[role=dialog] input[type=password], dialog input[type=password]");
      const asked = await password.waitFor({ timeout: 5000 }).then(() => true, () => false);
      if (asked) {
        await password.fill(env.PASSWORD);
        await page.locator(".dialog-buttons button").last().click();
      }
      await page.waitForFunction(([row, old]) => [...document.querySelectorAll(".admin-storage tbody tr")]
        .some((tr) => tr.querySelector("th").textContent === row && tr.querySelector("td").textContent !== old), changed);
      return rows();
    };
    out.afterCaches = await clean("Clear caches", ["Caches", out.before.Caches]);
    // Two destructive requests in the same second are rate limited (429, Retry-After 1).
    await page.waitForTimeout(3000);
    out.afterLogs = await clean("Clear rotated logs", ["Logs", out.before.Logs]);
  } catch (error) {
    out.error = String(error.message).slice(0, 600);
    out.page = (await page.evaluate(() => document.body.innerText.replace(/\s+/g, " "))).slice(-700);
  }
  console.log(JSON.stringify(out));
  await browser.close();
})();
