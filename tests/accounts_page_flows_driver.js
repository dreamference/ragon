// Drives the shipped Account page (/account) and sign-in page (/signin) in Chromium.
// Usage: node accounts_page_flows_driver.js <action>; one JSON object on the last line.
// Env: BASE, STATE (storage-state file), USER, PASSWORD, NEW_PASSWORD, KIND, CHAT_IDENTITY.
const { chromium } = require("playwright");
const env = process.env;
const timeout = 8000;

async function openAccount(page) {
  const response = await page.goto(env.BASE + "/account");
  if (response.status() !== 200) throw new Error(`Account page returned HTTP ${response.status()}`);
}

async function submitPassword(page) {
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  await page.press("#password", "Enter");
}

(async () => {
  const browser = await chromium.launch();
  try {
    const action = process.argv[2];
    const fresh = action === "account-signin" || action === "login-must-change";
    const ctx = await browser.newContext(fresh ? {} : { storageState: env.STATE });
    const page = await ctx.newPage();
    page.setDefaultTimeout(timeout);
    const out = {};
    if (action === "account-signin") {
      await page.goto(env.BASE + "/");
      const landed = page.waitForNavigation({ timeout: 15000 });
      await Promise.all([landed, submitPassword(page)]);
      await openAccount(page);
      await page.locator("#signed-in").waitFor();
      await ctx.storageState({ path: env.STATE });
    } else if (action === "login-must-change") {
      await page.goto(env.BASE + "/signin");
      await submitPassword(page);
      await page.locator("#new-password").waitFor();
      await page.fill("#new-password", env.NEW_PASSWORD);
      await page.press("#new-password", "Enter");
      await page.locator("#done").waitFor();
    } else if (action === "account-must-change") {
      // Keep the signed-in browser device cookie and start with empty Account page storage.
      // This opens the real Account page and exercises its own sign-in form.
      await ctx.addInitScript(() => localStorage.clear());
      await openAccount(page);
      await submitPassword(page);
      await page.locator("#new-password").waitFor();
      // The Account page cleared the current password after the first response.
      await page.fill("#password", env.PASSWORD);
      await page.fill("#new-password", env.NEW_PASSWORD);
      await page.press("#new-password", "Enter");
      await page.locator("#identity-rows").getByRole("cell", { name: env.USER, exact: true }).waitFor();
      await page.locator("#signed-in").waitFor();
    } else {
      if (action === "bindings") {
        // Deliver the real binding response after the panel is visible, to exercise the loading race.
        await page.route("**/api/admin/v1/account/bindings", async (route) => {
          await page.locator("#signed-in").waitFor();
          await new Promise((resolve) => setTimeout(resolve, 500));
          await route.continue();
        });
      }
      await openAccount(page);
      await page.locator("#signed-in").waitFor();
      if (action === "pair") {
        await page.selectOption("#pair-kind", env.KIND);
        if (env.KIND === "signal") await page.fill("#pair-password", env.PASSWORD);
        await page.click("#pair-phone");
        await page.waitForFunction(() => /[A-Z0-9]{4,}\s*$/.test(document.querySelector("#pairing-code").textContent));
        out.shown = (await page.locator("#pairing-code").textContent()).trim();
      } else {
        const row = page.locator("#bindings tr")
          .filter({ has: page.getByRole("cell", { name: env.KIND, exact: true }) })
          .filter({ has: page.getByRole("cell", { name: env.CHAT_IDENTITY, exact: true }) });
        if (action === "bindings") {
          try {
            await row.waitFor();
            const cells = await row.locator("td").allTextContents();
            out.binding = cells.slice(0, 2);
          } finally {
            await page.unrouteAll({ behavior: "wait" });
          }
        } else if (action === "unlink") {
          await row.waitFor();
          await row.getByRole("button").click();
          await row.waitFor({ state: "hidden" });
        } else {
          throw new Error("Unknown Account page action");
        }
      }
    }
    console.log(JSON.stringify(out));
  } finally {
    await browser.close();
  }
})().catch((error) => { console.error(String(error.stack || error)); process.exitCode = 1; });
