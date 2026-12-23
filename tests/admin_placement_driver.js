// Reads the two tables of Admin > Nodes in a real browser, for test_admin_placement_browser.py. First
// it sets one node's "takes sessions" box to ACCEPTS, or drains it or ends its drain with DRAINED
// ("true" or "false", at most one of them).
// Env: BASE, USER, PASSWORD, NODE_ID and NODE_NAME (the node), ACCEPTS, DRAINED (optional).
// Prints one JSON object, read after a reload: `rows` maps each node's id to whether its box is ticked,
// `drains` lists the names of the drain buttons.
const { chromium } = require("playwright");
const env = process.env;

(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(30000);
  const out = {};
  const row = page.locator("tr").filter({ has: page.getByRole("rowheader", { name: env.NODE_ID, exact: true }) });
  const box = row.locator('[data-admin-control="placement.accepts"]');
  const drain = (drained) => page.getByRole("button", { name: (drained ? "Undrain " : "Drain ") + env.NODE_NAME, exact: true });
  // The node asks for the password before a change, unless it was just given.
  const allow = async (changed) => {
    const password = page.locator("dialog input[type=password], [role=dialog] input[type=password]");
    if (await Promise.race([changed.then(() => false), password.waitFor().then(() => true)])) {
      await password.fill(env.PASSWORD);
      await page.locator(".dialog-buttons button").last().click();
    }
    await changed;
    await page.reload();
    await box.waitFor();
  };
  try {
    await page.goto(env.BASE + "/");
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    const landed = page.waitForNavigation();
    await page.press("#password", "Enter");
    await landed;
    await page.goto(env.BASE + "/?admin=nodes");
    await box.waitFor();
    if (env.ACCEPTS) {
      // The page reads the rule back from the node before it shows a box as changed.
      const changed = page.waitForFunction(([id, want]) => [...document.querySelectorAll("tr")].some((tr) =>
        tr.querySelector("th")?.textContent === id && String(tr.querySelector("input")?.checked) === want), [env.NODE_ID, env.ACCEPTS]);
      changed.catch(() => undefined);
      await box.click();
      await allow(changed);
    }
    if (env.DRAINED) {
      const drained = env.DRAINED === "true";
      await drain(!drained).click();
      await page.locator('[data-admin-control="nodes.drain-confirm"]').click();
      const changed = drain(drained).waitFor();
      changed.catch(() => undefined);
      await allow(changed);
    }
    const drains = page.locator('[data-admin-control="nodes.drain"]');
    await drains.first().waitFor();
    out.drains = await drains.evaluateAll((buttons) => buttons.map((button) => button.getAttribute("aria-label")));
    out.rows = await page.evaluate(() => Object.fromEntries([...document.querySelectorAll('[data-admin-control="placement.accepts"]')]
      .map((input) => [input.closest("tr").querySelector("th").textContent, input.checked])));
  } catch (error) {
    out.error = String(error.message).slice(0, 600);
    out.page = (await page.evaluate(() => document.body.innerText.replace(/\s+/g, " "))).slice(-900);
  }
  console.log(JSON.stringify(out));
  await browser.close();
})();
